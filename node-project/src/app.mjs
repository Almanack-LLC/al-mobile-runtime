// The application side of the embedded Node: the local bridge (protocol v1,
// docs/architecture.md section 6, PoC subset) and the guest.
import { readFileSync, unlinkSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import v8 from "node:v8";
import { checkSupport, createKernel } from "unkernel";
import { WebSocketServer } from "ws";

const DISTRO = path.join(import.meta.dirname, "..", "distro", "alpine.erofs");
// A 32-bit app process may not have room for one large contiguous wasm
// memory (the same size works in a plain executable), so step down (R13).
const MEMORY_MIB = [384, 256, 192, 128];
const MAX_FRAME = 64 * 1024;
const RING_BYTES = 64 * 1024; // output kept per session for reattach
const HIGH_WATER = 1024 * 1024; // pause pty reads above this much unsent output
const MAX_SESSIONS = 8;

export async function start({ server, token, bridge }) {
	const state = { vm: null, vmState: { state: "booting" }, diag: runtimeDiag(), checks: [] };
	const sessions = new Map(); // id -> session
	let nextId = 1;
	let client = null;

	const send = (msg) => {
		if (client && client.readyState === client.OPEN) client.send(JSON.stringify(msg));
	};
	const hello = () => ({
		t: "hello",
		v: 1,
		vm: bridge.fatal ? { state: "fatal" } : state.vmState,
		sessions: [...sessions.values()].map((s) => ({ id: s.id, cols: s.cols, rows: s.rows })),
	});
	const check = (name, ok, detail, ms) => {
		const c = { name, ok, detail, ms };
		state.checks.push(c);
		console.log(`[node-host] check ${JSON.stringify(c)}`);
		send({ t: "check", ...c });
	};
	const setVm = (vmState) => {
		state.vmState = vmState;
		send(hello());
	};

	// --- Guest ---------------------------------------------------------------

	const bootVm = async (label) => {
		let t = Date.now();
		setVm({ state: "booting" });
		for (const memoryMiB of MEMORY_MIB) {
			try {
				const vm = await createKernel({
					distro: DISTRO,
					memoryMiB,
					onProgress: (p) => send({ t: "boot", stage: p.stage }),
				});
				check(label, true, `memoryMiB ${memoryMiB}`, Date.now() - t);
				state.vm = vm;
				vm.exited.then((e) => {
					if (state.vm === vm) state.vm = null;
					for (const s of sessions.values()) endSession(s, { type: "vm_exited" });
					state.vmState = { state: "exited", exit: { kind: e.kind, code: e.code, reason: e.reason } };
					send({ t: "exited", kind: e.kind, code: e.code, reason: e.reason });
				});
				setVm({ state: "ready" });
				return vm;
			} catch (err) {
				check(label, false, `memoryMiB ${memoryMiB}: ${String(err?.message ?? err).slice(0, 200)}`, Date.now() - t);
				if (memoryMiB === MEMORY_MIB.at(-1)) throw err;
				t = Date.now();
			}
		}
	};
	const boot = async (label) => {
		try {
			await bootVm(label);
		} catch (err) {
			setVm({ state: "failed", error: { code: "boot_failed", message: String(err?.message ?? err).slice(0, 200) } });
		}
	};

	// --- Sessions --------------------------------------------------------------

	const endSession = (s, end) => {
		if (s.ended) return;
		s.ended = true;
		sessions.delete(s.id);
		send({ t: "end", id: s.id, ...end });
	};

	const openSession = async (rid, cols, rows) => {
		if (!state.vm) return send({ t: "error", rid, code: "no_vm", message: `the guest is ${state.vmState.state}` });
		if (sessions.size >= MAX_SESSIONS) return send({ t: "error", rid, code: "too_many_sessions", message: "too many sessions" });
		const pty = await state.vm.spawn(undefined, [], { cols, rows });
		const s = { id: nextId++, pty, cols, rows, ring: "", ended: false, paused: null };
		sessions.set(s.id, s);
		send({ t: "opened", rid, id: s.id });
		pump(s).catch(() => {});
		pty.ended.then(
			(e) => endSession(s, e.type === "exit" ? { code: e.code } : e.type === "signal" ? { signal: e.signal } : {}),
			() => endSession(s, {}),
		);
	};

	// Reads the pty, keeps the ring, and sends output while the socket keeps
	// up. Above HIGH_WATER it stops reading, so the guest program waits.
	const pump = async (s) => {
		const decoder = new TextDecoder("utf-8", { fatal: false });
		const reader = s.pty.output.getReader();
		const emit = (text) => {
			if (!text) return;
			// Echo latency: from the first input after idle to the next output.
			if (s.inAt) {
				console.log(`[node-host] echo ${Date.now() - s.inAt} ms`);
				s.inAt = 0;
			}
			s.ring = (s.ring + text).slice(-RING_BYTES);
			for (let i = 0; i < text.length; i += MAX_FRAME / 8) send({ t: "out", id: s.id, d: text.slice(i, i + MAX_FRAME / 8) });
		};
		for (;;) {
			while (client && client.bufferedAmount > HIGH_WATER) await new Promise((r) => setTimeout(r, 20));
			const { value, done } = await reader.read();
			if (done) break;
			emit(decoder.decode(value, { stream: true }));
		}
		emit(decoder.decode());
	};

	const handle = async (msg) => {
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
				send({ t: "out", id: s.id, d: s.ring });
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
				return selftest(msg.rid);
			default:
				return send({ t: "error", rid: msg.rid, code: "unsupported", message: `unsupported message ${msg.t}` });
		}
	};

	// --- Bridge ------------------------------------------------------------------

	const wss = new WebSocketServer({ noServer: true, maxPayload: MAX_FRAME });
	server.on("upgrade", (req, socket, head) => {
		if (req.headers.authorization !== `Bearer ${token}`) {
			socket.end("HTTP/1.1 401 Unauthorized\r\nConnection: close\r\n\r\n");
			return;
		}
		wss.handleUpgrade(req, socket, head, (ws) => {
			if (client) client.close(1000, "replaced");
			client = ws;
			ws.send(JSON.stringify(hello()));
			if (bridge.fatal) {
				ws.close(4001, "fatal");
				return;
			}
			ws.send(JSON.stringify({ t: "diag", diag: state.diag, checks: state.checks }));
			ws.on("message", (data) => {
				let msg;
				try {
					msg = JSON.parse(String(data));
				} catch {
					return;
				}
				void handle(msg).catch((err) => send({ t: "error", rid: msg.rid, code: "internal", message: String(err?.message ?? err).slice(0, 200) }));
			});
			ws.on("close", () => {
				if (client === ws) client = null;
			});
		});
	});
	bridge.onFatal.push((f) => {
		send({ t: "fatal", ...f });
		client?.close(4001, "fatal");
	});

	console.log(`[node-host] diag ${JSON.stringify(state.diag)}`);
	void (async () => {
		const support = await checkSupport();
		check("checkSupport", support.ok, JSON.stringify(support));
		if (!support.ok) return setVm({ state: "failed", error: { code: "unsupported", message: support.problems.join("; ") } });
		await boot("createKernel");
	})();

	// --- M1 self-test, on request -------------------------------------------------

	const selftest = async (rid) => {
		const run = async (name, cmd, expect = () => true) => {
			const t = Date.now();
			const r = await state.vm.exec("sh", ["-c", cmd], { user: "root" });
			const out = r.stdout.trim();
			check(name, r.exitCode === 0 && expect(out), out.slice(0, 300), Date.now() - t);
		};
		const ended = async (name, expectKind, trigger) => {
			const vm = state.vm;
			const t = Date.now();
			trigger(vm).catch(() => {});
			const e = await vm.exited;
			check(name, e.kind === expectKind, `${e.kind} ${e.code} ${e.reason}`, Date.now() - t);
			await new Promise((r) => setTimeout(r, 1000));
		};
		if (!state.vm) return send({ t: "error", rid, code: "no_vm", message: "the guest is not running" });
		await run("uname", "uname -a", (o) => o.includes("aarch64"));
		await run("alpine-release", "cat /etc/alpine-release", (o) => o === "3.24.4");
		await run("root-overlay", "mount | grep ' / '", (o) => o.startsWith("overlay") && o.includes("/kw/distro"));
		await run("workload sort 20000", "seq 20000 | sort -r | head -1", (o) => o === "9999");
		const stats = state.vm.stats();
		check("stats", true, JSON.stringify({ compileMs: Math.round(stats.compileMs), uptimeMs: Math.round(stats.uptimeMs), jit: stats.jit }));
		await run("workload 96 MiB in /tmp", "dd if=/dev/zero of=/tmp/z bs=1M count=96 2>&1 | tail -1; rm /tmp/z");
		check("memory after workload", true, memory());
		await ended("poweroff", "halt", (vm) => vm.exec("poweroff", [], { user: "root" }));
		await bootVm("reboot after halt");
		await run("uname after halt", "uname -m", (o) => o === "aarch64");
		await ended("guest panic", "panic", (vm) => vm.exec("sh", ["-c", "echo c > /proc/sysrq-trigger"], { user: "root" }));
		await bootVm("reboot after panic");
		await run("uname after panic", "uname -m", (o) => o === "aarch64");
		check("memory at end", true, memory());
		send({ t: "selftest_done", rid });
	};
}

function memory() {
	let status;
	try {
		status = readFileSync("/proc/self/status", "utf8");
	} catch {
		return `rss ${Math.round(process.memoryUsage().rss / 1048576)} MiB`;
	}
	const kb = (k) => Number(status.match(new RegExp(`^${k}:\\s+(\\d+)`, "m"))?.[1] ?? 0);
	return `rss ${Math.round(kb("VmRSS") / 1024)} MiB, peak ${Math.round(kb("VmHWM") / 1024)} MiB`;
}

function runtimeDiag() {
	const tmp = os.tmpdir();
	let tmpWrite = false;
	try {
		const f = path.join(tmp, `probe-${process.pid}`);
		writeFileSync(f, "ok");
		unlinkSync(f);
		tmpWrite = true;
	} catch {}
	return {
		node: process.versions.node,
		v8: process.versions.v8,
		mobile: process.versions.mobile ?? null,
		arch: process.arch,
		execArgv: process.execArgv,
		heapLimitMiB: Math.round(v8.getHeapStatistics().heap_size_limit / 1048576),
		tmpdir: tmp,
		tmpWrite,
		homedir: os.homedir(),
		jspi: typeof WebAssembly.Suspending === "function" && typeof WebAssembly.promising === "function",
	};
}
