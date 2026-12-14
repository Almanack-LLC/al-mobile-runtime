import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import { chmodSync, mkdtempSync, rmSync, statSync } from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { createBridge } from "../src/bridge.mjs";

function makeFakePty() {
	let controller;
	const output = new ReadableStream({
		start(c) {
			controller = c;
		},
	});
	let resolveEnded;
	const ended = new Promise((r) => {
		resolveEnded = r;
	});
	const writes = [];
	const resizes = [];
	let closed = false;
	return {
		output,
		ended,
		writes,
		resizes,
		push(text) {
			controller.enqueue(new TextEncoder().encode(text));
		},
		async write(d) {
			writes.push(d);
		},
		resize(cols, rows) {
			resizes.push({ cols, rows });
		},
		close() {
			if (closed) return;
			closed = true;
			try {
				controller.close();
			} catch {}
			resolveEnded({ type: "exit", code: 0 });
		},
	};
}

function makeFakeVm() {
	let resolveExited;
	const exited = new Promise((r) => {
		resolveExited = r;
	});
	const ptys = [];
	return {
		exited,
		ptys,
		async spawn(_cmd, _args, opts) {
			const pty = makeFakePty();
			pty.initialSize = opts;
			ptys.push(pty);
			return pty;
		},
		halt() {
			resolveExited({ kind: "halt", code: 0, reason: "poweroff" });
		},
	};
}

class LineClient {
	constructor(socket) {
		this.socket = socket;
		this.queue = [];
		this.waiters = [];
		this.closed = false;
		let buf = "";
		socket.setEncoding("utf8");
		socket.on("data", (chunk) => {
			buf += chunk;
			let nl;
			while ((nl = buf.indexOf("\n")) !== -1) {
				const line = buf.slice(0, nl);
				buf = buf.slice(nl + 1);
				const msg = JSON.parse(line);
				if (this.waiters.length) this.waiters.shift()(msg);
				else this.queue.push(msg);
			}
		});
		this.closePromise = new Promise((resolve) => {
			socket.on("close", () => {
				this.closed = true;
				while (this.waiters.length) this.waiters.shift()(null);
				resolve();
			});
		});
	}

	send(obj) {
		this.socket.write(`${JSON.stringify(obj)}\n`);
	}

	sendRaw(raw) {
		this.socket.write(raw);
	}

	next(timeoutMs = 2000) {
		if (this.queue.length) return Promise.resolve(this.queue.shift());
		if (this.closed) return Promise.resolve(null);
		return new Promise((resolve, reject) => {
			const timer = setTimeout(() => reject(new Error("timed out waiting for message")), timeoutMs);
			this.waiters.push((msg) => {
				clearTimeout(timer);
				resolve(msg);
			});
		});
	}

	async nextOfType(t) {
		for (;;) {
			const msg = await this.next();
			if (msg === null) throw new Error(`socket closed waiting for ${t}`);
			if (msg.t === t) return msg;
		}
	}

	close() {
		this.socket.destroy();
		return this.closePromise;
	}
}

async function setupHarness(opts = {}) {
	const dir = mkdtempSync(path.join(os.tmpdir(), "al-bridge-test-"));
	const sockPath = path.join(dir, "bridge.sock");
	const server = net.createServer();
	await new Promise((resolve, reject) => {
		server.once("error", reject);
		server.listen(sockPath, resolve);
	});
	chmodSync(sockPath, 0o600);
	const token = "a".repeat(64);
	const bridge = { fatal: null, onFatal: [] };
	const vm = makeFakeVm();
	const instance = createBridge({
		server,
		token,
		bridge,
		bootVm: async () => vm,
		checkSupport: async () => ({ ok: true, wasm: true, bigint: true, jspi: true, problems: [] }),
		diag: { node: process.versions.node },
		...opts,
	});
	await instance.readyPromise;

	const sockets = new Set();
	server.on("connection", (s) => {
		sockets.add(s);
		s.on("close", () => sockets.delete(s));
	});

	const connect = async () => {
		const sock = net.createConnection(sockPath);
		await new Promise((resolve, reject) => {
			sock.once("connect", resolve);
			sock.once("error", reject);
		});
		return new LineClient(sock);
	};

	const cleanup = async () => {
		for (const s of sockets) s.destroy();
		await new Promise((resolve) => server.close(() => resolve()));
		rmSync(dir, { recursive: true, force: true });
	};

	return { sockPath, token, bridge, vm, instance, connect, cleanup };
}

test("unix socket mode is 0600 and rejects wrong token, non-auth frame, and malformed pre-auth JSON", async () => {
	const h = await setupHarness();
	try {
		assert.equal(statSync(h.sockPath).mode & 0o777, 0o600);

		// Wrong token
		const c1 = await h.connect();
		c1.send({ t: "auth", token: "b".repeat(64) });
		const err1 = await c1.next();
		assert.equal(err1.t, "error");
		assert.equal(err1.code, "unauthorized");
		await c1.closePromise;

		// Non-auth first frame
		const c2 = await h.connect();
		c2.send({ t: "open", rid: 1, cols: 80, rows: 24 });
		const err2 = await c2.next();
		assert.equal(err2.t, "error");
		assert.equal(err2.code, "unauthorized");
		await c2.closePromise;

		// Malformed JSON before auth
		const c3 = await h.connect();
		c3.sendRaw("not-json\n");
		const err3 = await c3.next();
		assert.equal(err3.t, "error");
		assert.equal(err3.code, "unauthorized");
		await c3.closePromise;
	} finally {
		await h.cleanup();
	}
});

test("auth succeeds, ignores invalid post-auth JSON, and closes on oversized frame", async () => {
	const h = await setupHarness({ maxFrame: 256 });
	try {
		const c = await h.connect();
		c.send({ t: "auth", token: h.token });
		const hello = await c.next();
		assert.equal(hello.t, "hello");
		assert.equal(hello.v, 1);
		assert.equal(hello.vm.state, "ready");
		const diag = await c.next();
		assert.equal(diag.t, "diag");

		// Invalid JSON after auth is ignored; connection stays alive
		c.sendRaw("{broken json\n");
		c.send({ t: "unknown_cmd", rid: 1 });
		const err = await c.next();
		assert.equal(err.t, "error");
		assert.equal(err.code, "unsupported");

		// Oversized line closes the socket
		c.sendRaw(`${"x".repeat(300)}\n`);
		await c.closePromise;
	} finally {
		await h.cleanup();
	}
});

test("session lifecycle, validation, client replacement, and ring replay on attach", async () => {
	const h = await setupHarness({ ringChars: 16 });
	try {
		const c1 = await h.connect();
		c1.send({ t: "auth", token: h.token });
		await c1.nextOfType("diag");

		// Validation: bad_size
		c1.send({ t: "open", rid: 1, cols: 0, rows: 24 });
		const badSize = await c1.next();
		assert.equal(badSize.code, "bad_size");

		// Open session
		c1.send({ t: "open", rid: 2, cols: 80, rows: 24 });
		const opened = await c1.nextOfType("opened");
		assert.equal(opened.rid, 2);
		assert.equal(opened.id, 1);

		// Input, resize, output
		c1.send({ t: "in", id: 1, d: "uname -a\n" });
		c1.send({ t: "resize", id: 1, cols: 100, rows: 30 });
		// Wait for resize to be processed on the server before asserting
		await new Promise((r) => setTimeout(r, 20));
		h.vm.ptys[0].push("0123456789abcdefghij"); // 20 chars, ring keeps last 16
		const out = await c1.nextOfType("out");
		assert.equal(out.d, "0123456789abcdefghij");
		assert.deepEqual(h.vm.ptys[0].writes, ["uname -a\n"]);
		assert.deepEqual(h.vm.ptys[0].resizes, [{ cols: 100, rows: 30 }]);

		// Second client replaces first; session survives and replays last 16 chars
		const c2 = await h.connect();
		c2.send({ t: "auth", token: h.token });
		const hello2 = await c2.next();
		assert.equal(hello2.t, "hello");
		assert.deepEqual(hello2.sessions, [{ id: 1, cols: 100, rows: 30 }]);
		await c2.nextOfType("diag");
		await c1.closePromise;

		c2.send({ t: "attach", rid: 1, id: 1 });
		const replay = await c2.nextOfType("out");
		assert.equal(replay.d, "456789abcdefghij");
		const attached = await c2.nextOfType("attached");
		assert.equal(attached.rid, 1);

		// Close session -> end
		c2.send({ t: "close", id: 1 });
		const end = await c2.nextOfType("end");
		assert.equal(end.id, 1);
		assert.equal(end.code, 0);
		await c2.close();
	} finally {
		await h.cleanup();
	}
});

test("multibyte live output, ring eviction, and attach replay stay within maxFrame UTF-8 bytes without lone surrogates", async () => {
	const maxFrame = 256;
	// Odd ringChars so slicing across repeating 2-code-unit emoji forces a surrogate-pair cut
	const h = await setupHarness({ maxFrame, ringChars: 31 });
	try {
		const c1 = await h.connect();
		c1.send({ t: "auth", token: h.token });
		await c1.nextOfType("diag");

		c1.send({ t: "open", rid: 1, cols: 80, rows: 24 });
		await c1.nextOfType("opened");

		// 4-byte emoji + CJK + JSON-escaped control chars, larger than both maxFrame and ringChars
		const payload = "🚀".repeat(25) + "你好\x1b[31m世界\n";
		h.vm.ptys[0].push(payload);
		let live = "";
		while (live.length < payload.length) {
			const msg = await c1.nextOfType("out");
			const encodedBytes = Buffer.byteLength(JSON.stringify(msg), "utf8");
			assert.ok(encodedBytes <= maxFrame, `live frame ${encodedBytes} > ${maxFrame}`);
			assert.ok(msg.d.isWellFormed(), "live chunk split a surrogate pair");
			live += msg.d;
		}
		assert.equal(live, payload);

		// Reattach from second client: ring overflowed, replay must be well-formed and <= maxFrame
		const c2 = await h.connect();
		c2.send({ t: "auth", token: h.token });
		await c2.nextOfType("diag");
		await c1.closePromise;

		c2.send({ t: "attach", rid: 1, id: 1 });
		let replayed = "";
		for (;;) {
			const msg = await c2.next();
			if (msg.t === "attached") break;
			assert.equal(msg.t, "out");
			const encodedBytes = Buffer.byteLength(JSON.stringify(msg), "utf8");
			assert.ok(encodedBytes <= maxFrame, `replay frame ${encodedBytes} > ${maxFrame}`);
			assert.ok(msg.d.isWellFormed(), "replay chunk split a surrogate pair");
			replayed += msg.d;
		}
		assert.ok(replayed.length > 0 && replayed.length <= 31);
		assert.ok(replayed.isWellFormed(), "replayed ring has lone surrogate");
		assert.ok(payload.endsWith(replayed));
		await c2.close();
	} finally {
		await h.cleanup();
	}
});

test("reconnect diag frame stays within maxFrame UTF-8 bytes even with escaped multibyte check history", async () => {
	const maxFrame = 512;
	const h = await setupHarness({
		maxFrame,
		bootVm: async (_label, { check }) => {
			for (let i = 0; i < 40; i++) {
				check(`step-${i}`, true, `你好\x1b\u0000🚀${i}`.repeat(6), i);
			}
			return makeFakeVm();
		},
	});
	try {
		const c = await h.connect();
		c.send({ t: "auth", token: h.token });
		const hello = await c.next();
		assert.equal(hello.t, "hello");
		const diag = await c.next();
		assert.equal(diag.t, "diag");
		const encodedBytes = Buffer.byteLength(JSON.stringify(diag), "utf8");
		assert.ok(encodedBytes <= maxFrame, `diag frame ${encodedBytes} > ${maxFrame}`);
		assert.ok(diag.checks.length < 40, "expected oldest checks to be trimmed to fit maxFrame");
		await c.close();
	} finally {
		await h.cleanup();
	}
});

test("backpressure pauses PTY reads above highWater and resumes when drained", async () => {
	const server = new EventEmitter();
	const token = "a".repeat(64);
	const bridge = { fatal: null, onFatal: [] };

	let pullCount = 0;
	let stopStream = false;
	const output = new ReadableStream(
		{
			pull(controller) {
				if (stopStream) {
					controller.close();
					return;
				}
				pullCount += 1;
				controller.enqueue(new TextEncoder().encode(`chunk-${pullCount}\n`));
			},
		},
		{ highWaterMark: 1 },
	);
	const fakeVm = {
		exited: new Promise(() => {}),
		async spawn() {
			return {
				output,
				ended: new Promise(() => {}),
				async write() {},
				resize() {},
				close() {},
			};
		},
	};

	const instance = createBridge({
		server,
		token,
		bridge,
		bootVm: async () => fakeVm,
		checkSupport: async () => ({ ok: true, wasm: true, bigint: true, jspi: true, problems: [] }),
		diag: { node: process.versions.node },
		highWater: 100,
		pollMs: 10,
	});
	await instance.readyPromise;

	// Controlled socket whose writableLength crosses highWater on the first out frame
	const sock = new EventEmitter();
	sock.destroyed = false;
	sock.writable = true;
	sock.writableLength = 0;
	const received = [];
	sock.write = (line) => {
		const msg = JSON.parse(line);
		received.push(msg);
		if (msg.t === "out") sock.writableLength = 200; // exceed highWater=100
		return true;
	};
	sock.end = () => {
		sock.destroyed = true;
		sock.emit("close");
	};
	sock.destroy = sock.end;

	server.emit("connection", sock);
	sock.emit("data", Buffer.from(`${JSON.stringify({ t: "auth", token })}\n`));
	sock.emit("data", Buffer.from(`${JSON.stringify({ t: "open", rid: 1, cols: 80, rows: 24 })}\n`));

	// Wait until the first out frame triggers highWater
	await new Promise((r) => setTimeout(r, 40));
	const pausedPulls = pullCount;
	const pausedOuts = received.filter((m) => m.t === "out").length;
	assert.ok(pausedOuts >= 1, "expected at least one out frame before pausing");

	// While writableLength > highWater, PTY reads must stay paused
	await new Promise((r) => setTimeout(r, 60));
	assert.equal(pullCount, pausedPulls, "PTY pullCount advanced while socket was above highWater");
	assert.equal(received.filter((m) => m.t === "out").length, pausedOuts);

	// Drain the socket: reads must resume
	sock.writableLength = 0;
	await new Promise((r) => setTimeout(r, 40));
	assert.ok(pullCount > pausedPulls, "PTY pullCount did not resume after socket drained");
	stopStream = true;
	sock.destroy();
});

test("fatal state notifies active client and closes subsequent connections with vm.state=fatal", async () => {
	const h = await setupHarness();
	try {
		const c1 = await h.connect();
		c1.send({ t: "auth", token: h.token });
		await c1.nextOfType("diag");

		h.bridge.fatal = { code: "uncaught_exception", message: "boom" };
		for (const fn of h.bridge.onFatal) fn(h.bridge.fatal);

		const fatal = await c1.nextOfType("fatal");
		assert.equal(fatal.code, "uncaught_exception");
		assert.equal(fatal.message, "boom");
		await c1.closePromise;

		const c2 = await h.connect();
		c2.send({ t: "auth", token: h.token });
		const hello = await c2.next();
		assert.equal(hello.t, "hello");
		assert.equal(hello.vm.state, "fatal");
		await c2.closePromise;
	} finally {
		await h.cleanup();
	}
});
