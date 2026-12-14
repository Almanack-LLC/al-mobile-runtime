// Local bridge over a Unix domain socket (NDJSON framing, protocol v1 PoC subset).
// Spec: openspec/specs/local-bridge/spec.md + openspec/changes/m3-network/.
import crypto from "node:crypto";

export const MAX_FRAME = 64 * 1024;
export const RING_CHARS = 64 * 1024;
export const HIGH_WATER = 1024 * 1024;
export const MAX_SESSIONS = 8;
const MAX_CHECKS = 64;

function tokensEqual(expected, received) {
	if (typeof received !== "string") return false;
	const a = Buffer.from(expected, "utf8");
	const b = Buffer.from(received, "utf8");
	return a.length === b.length && crypto.timingSafeEqual(a, b);
}

function writeLine(socket, msg) {
	if (!socket || socket.destroyed || !socket.writable) return false;
	socket.write(`${JSON.stringify(msg)}\n`);
	return true;
}

export function createBridge({
	server,
	token,
	bridge,
	bootVm,
	checkSupport,
	diag,
	selftest,
	highWater = HIGH_WATER,
	ringChars = RING_CHARS,
	maxFrame = MAX_FRAME,
	maxSessions = MAX_SESSIONS,
	pollMs = 20,
}) {
	const state = { vm: null, vmState: { state: "booting" }, diag, checks: [] };
	const sessions = new Map(); // id -> session
	let nextId = 1;
	let client = null;

	const send = (msg) => {
		writeLine(client, msg);
	};
	const hello = () => ({
		t: "hello",
		v: 1,
		vm: bridge.fatal ? { state: "fatal" } : state.vmState,
		sessions: [...sessions.values()].map((s) => ({ id: s.id, cols: s.cols, rows: s.rows })),
	});
	const diagFrame = () => {
		let checks = state.checks.slice();
		let frame = { t: "diag", diag: state.diag, checks };
		while (checks.length > 0 && Buffer.byteLength(JSON.stringify(frame), "utf8") > maxFrame) {
			checks = checks.slice(1);
			frame = { t: "diag", diag: state.diag, checks };
		}
		return frame;
	};
	const check = (name, ok, detail, ms) => {
		const c = { name, ok, detail, ms };
		state.checks.push(c);
		if (state.checks.length > MAX_CHECKS) state.checks.splice(0, state.checks.length - MAX_CHECKS);
		console.log(`[node-host] check ${JSON.stringify(c)}`);
		send({ t: "check", ...c });
	};
	const setVm = (vmState) => {
		state.vmState = vmState;
		send(hello());
	};

	const endSession = (s, end) => {
		if (s.ended) return;
		s.ended = true;
		sessions.delete(s.id);
		send({ t: "end", id: s.id, ...end });
	};

	const attachVm = (vm) => {
		state.vm = vm;
		vm.exited.then((e) => {
			if (state.vm === vm) state.vm = null;
			for (const s of [...sessions.values()]) endSession(s, { type: "vm_exited" });
			state.vmState = { state: "exited", exit: { kind: e.kind, code: e.code, reason: e.reason } };
			send({ t: "exited", kind: e.kind, code: e.code, reason: e.reason });
		});
		setVm({ state: "ready" });
	};

	const boot = async (label) => {
		setVm({ state: "booting" });
		try {
			const vm = await bootVm(label, {
				onProgress: (p) => send({ t: "boot", stage: p.stage }),
				check,
			});
			attachVm(vm);
			return vm;
		} catch (err) {
			setVm({
				state: "failed",
				error: { code: "boot_failed", message: String(err?.message ?? err).slice(0, 200) },
			});
			return null;
		}
	};

	// Splits `text` into valid UTF-16 chunks whose encoded JSON `out` frame
	// never exceeds `maxFrame` UTF-8 bytes (used for both live output and attach replay).
	const sendOut = (id, text) => {
		if (!text) return;
		const maxChunkChars = Math.max(1, Math.min(8192, Math.floor(maxFrame / 8)));
		let i = 0;
		while (i < text.length) {
			let end = Math.min(text.length, i + maxChunkChars);
			// Avoid splitting a UTF-16 surrogate pair
			if (end < text.length && text.charCodeAt(end - 1) >= 0xd800 && text.charCodeAt(end - 1) <= 0xdbff) {
				end -= 1;
				if (end === i) end = Math.min(text.length, i + 2);
			}
			let slice = text.slice(i, end);
			while (Buffer.byteLength(JSON.stringify({ t: "out", id, d: slice }), "utf8") > maxFrame && slice.length > 1) {
				let nextLen = Math.max(1, Math.floor(slice.length / 2));
				if (slice.charCodeAt(nextLen - 1) >= 0xd800 && slice.charCodeAt(nextLen - 1) <= 0xdbff && nextLen > 1) {
					nextLen -= 1;
				}
				slice = slice.slice(0, nextLen);
			}
			send({ t: "out", id, d: slice });
			i += slice.length;
		}
	};

	const pump = async (s) => {
		const decoder = new TextDecoder("utf-8", { fatal: false });
		const reader = s.pty.output.getReader();
		const emit = (text) => {
			if (!text) return;
			if (s.inAt) {
				console.log(`[node-host] echo ${Date.now() - s.inAt} ms`);
				s.inAt = 0;
			}
			let nextRing = (s.ring + text).slice(-ringChars);
			// Drop an orphaned UTF-16 low surrogate if eviction cut through a surrogate pair
			if (nextRing.length > 0 && nextRing.charCodeAt(0) >= 0xdc00 && nextRing.charCodeAt(0) <= 0xdfff) {
				nextRing = nextRing.slice(1);
			}
			s.ring = nextRing;
			sendOut(s.id, text);
		};
		for (;;) {
			while (client && !client.destroyed && client.writableLength > highWater) {
				await new Promise((r) => setTimeout(r, pollMs));
			}
			const { value, done } = await reader.read();
			if (done) break;
			emit(decoder.decode(value, { stream: true }));
		}
		emit(decoder.decode());
	};

	const openSession = async (rid, cols, rows) => {
		if (!state.vm) return send({ t: "error", rid, code: "no_vm", message: `the guest is ${state.vmState.state}` });
		if (sessions.size >= maxSessions) return send({ t: "error", rid, code: "too_many_sessions", message: "too many sessions" });
		const pty = await state.vm.spawn(undefined, [], { cols, rows });
		const s = { id: nextId++, pty, cols, rows, ring: "", ended: false, inAt: 0 };
		sessions.set(s.id, s);
		send({ t: "opened", rid, id: s.id });
		pump(s).catch(() => {});
		pty.ended.then(
			(e) => endSession(s, e.type === "exit" ? { code: e.code } : e.type === "signal" ? { signal: e.signal } : {}),
			() => endSession(s, {}),
		);
	};

	const handle = async (msg) => {
		if (!msg || typeof msg !== "object") return;
		const s = typeof msg.id === "number" ? sessions.get(msg.id) : undefined;
		const validSize = (c, r) => Number.isInteger(c) && Number.isInteger(r) && c >= 1 && c <= 1000 && r >= 1 && r <= 1000;
		switch (msg.t) {
			case "open":
				if (!validSize(msg.cols, msg.rows)) return send({ t: "error", rid: msg.rid, code: "bad_size", message: "bad size" });
				return openSession(msg.rid, msg.cols, msg.rows).catch((err) =>
					send({ t: "error", rid: msg.rid, code: "spawn_failed", message: String(err?.message ?? err).slice(0, 200) }),
				);
			case "attach":
				if (!s) return send({ t: "error", rid: msg.rid, code: "no_session", message: "no such session" });
				sendOut(s.id, s.ring);
				return send({ t: "attached", rid: msg.rid, id: s.id });
			case "in":
				if (!s) return send({ t: "error", id: msg.id, code: "no_session", message: "no such session" });
				if (!s.inAt) s.inAt = Date.now();
				return s.pty.write(String(msg.d)).catch(() => {});
			case "resize":
				if (!s) return send({ t: "error", id: msg.id, code: "no_session", message: "no such session" });
				if (!validSize(msg.cols, msg.rows)) return send({ t: "error", id: msg.id, code: "bad_size", message: "bad size" });
				s.cols = msg.cols;
				s.rows = msg.rows;
				return s.pty.resize(msg.cols, msg.rows);
			case "close":
				return s?.pty.close();
			case "reboot":
				if (state.vm) return send({ t: "error", rid: msg.rid, code: "running", message: "the guest is running" });
				return boot("reboot");
			case "selftest":
				if (!selftest) return send({ t: "error", rid: msg.rid, code: "unsupported", message: "selftest unavailable" });
				return selftest(msg.rid, { state, check, bootVm, attachVm, send });
			default:
				return send({ t: "error", rid: msg.rid, code: "unsupported", message: `unsupported message ${msg.t}` });
		}
	};

	server.on("connection", (socket) => {
		let authed = false;
		let buf = Buffer.alloc(0);

		const rejectUnauth = () => {
			writeLine(socket, { t: "error", code: "unauthorized", message: "unauthorized" });
			socket.end();
			socket.destroySoon?.();
		};

		const onLine = (lineBuf) => {
			if (lineBuf.length > maxFrame) {
				socket.destroy();
				return false;
			}
			const text = lineBuf.toString("utf8");
			let msg;
			try {
				msg = JSON.parse(text);
			} catch {
				if (!authed) {
					rejectUnauth();
					return false;
				}
				return true;
			}
			if (!authed) {
				if (!msg || msg.t !== "auth" || !tokensEqual(token, msg.token)) {
					rejectUnauth();
					return false;
				}
				authed = true;
				if (client && client !== socket) {
					client.end();
					client.destroy();
				}
				client = socket;
				writeLine(socket, hello());
				if (bridge.fatal) {
					socket.end();
					return false;
				}
				writeLine(socket, diagFrame());
				return true;
			}
			if (client !== socket) return false;
			void handle(msg).catch((err) =>
				send({ t: "error", rid: msg?.rid, code: "internal", message: String(err?.message ?? err).slice(0, 200) }),
			);
			return true;
		};

		socket.on("data", (chunk) => {
			buf = buf.length === 0 ? chunk : Buffer.concat([buf, chunk]);
			let nl;
			while ((nl = buf.indexOf(0x0a)) !== -1) {
				const line = buf.subarray(0, nl);
				buf = buf.subarray(nl + 1);
				if (!onLine(line)) return;
			}
			if (buf.length > maxFrame) {
				socket.destroy();
			}
		});

		socket.on("close", () => {
			if (client === socket) client = null;
		});
		socket.on("error", () => {
			if (client === socket) client = null;
		});
	});

	bridge.onFatal.push((f) => {
		if (client && !client.destroyed) {
			writeLine(client, { t: "fatal", ...f });
			client.end();
		}
	});

	const readyPromise = (async () => {
		const support = await checkSupport();
		check("checkSupport", support.ok, JSON.stringify(support));
		if (!support.ok) {
			setVm({ state: "failed", error: { code: "unsupported", message: support.problems.join("; ") } });
			return;
		}
		await boot("createKernel");
	})();

	return { state, sessions, readyPromise };
}
