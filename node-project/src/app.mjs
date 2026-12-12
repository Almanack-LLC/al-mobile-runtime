// The application side of the embedded Node: the local bridge (protocol v1,
// docs/architecture.md section 6) and, for M0/M1, the runtime and boot checks.
import { readFileSync, unlinkSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import v8 from "node:v8";
import { checkSupport, createKernel } from "unkernel";
import { WebSocketServer } from "ws";

const DISTRO = path.join(import.meta.dirname, "..", "distro", "alpine.erofs");
const MEMORY_MIB = [384, 256, 192, 128];

export async function start({ server, token, bridge }) {
	const state = { vm: { state: "booting" }, diag: {}, checks: [] };
	let client = null;

	const send = (msg) => {
		if (client && client.readyState === client.OPEN) client.send(JSON.stringify(msg));
	};
	const hello = () => ({ t: "hello", v: 1, vm: bridge.fatal ? { state: "fatal" } : state.vm, sessions: [] });

	const wss = new WebSocketServer({ noServer: true, maxPayload: 64 * 1024 });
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
			ws.on("close", () => {
				if (client === ws) client = null;
			});
		});
	});
	bridge.onFatal.push((f) => {
		send({ t: "fatal", ...f });
		client?.close(4001, "fatal");
	});

	state.diag = runtimeDiag();
	console.log(`[node-host] diag ${JSON.stringify(state.diag)}`);
	// The boot runs after the bridge is up; its progress goes to the UI.
	void boot(state, send).catch((err) => {
		state.vm = { state: "failed", error: { code: "boot_failed", message: String(err?.message ?? err).slice(0, 200) } };
		console.error(`[node-host] boot failed: ${state.vm.error.message}`);
		send({ t: "hello", v: 1, vm: state.vm, sessions: [] });
	});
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

async function boot(state, send) {
	const check = (name, ok, detail, ms) => {
		const c = { name, ok, detail, ms };
		state.checks.push(c);
		console.log(`[node-host] check ${JSON.stringify(c)}`);
		send({ t: "check", ...c });
	};

	const support = await checkSupport();
	check("checkSupport", support.ok, JSON.stringify(support));
	if (!support.ok) throw new Error(`unkernel checkSupport failed: ${support.problems.join("; ")}`);

	// A 32-bit app process may not have room for one large contiguous wasm
	// memory (the same size works in a plain executable), so step down.
	const bootVm = async (label) => {
		let t = Date.now();
		for (const memoryMiB of MEMORY_MIB) {
			try {
				const vm = await createKernel({
					distro: DISTRO,
					memoryMiB,
					onProgress: (p) => send({ t: "boot", stage: p.stage }),
				});
				check(label, true, `memoryMiB ${memoryMiB}`, Date.now() - t);
				state.vm = { state: "ready" };
				send({ t: "hello", v: 1, vm: state.vm, sessions: [] });
				vm.exited.then((e) => {
					state.vm = { state: "exited", exit: { kind: e.kind, code: e.code, reason: e.reason } };
					send({ t: "exited", kind: e.kind, code: e.code, reason: e.reason });
				});
				return vm;
			} catch (err) {
				check(label, false, `memoryMiB ${memoryMiB}: ${String(err?.message ?? err).slice(0, 200)}`, Date.now() - t);
				if (memoryMiB === MEMORY_MIB.at(-1)) throw err;
				t = Date.now();
			}
		}
	};
	const run = async (vm, name, cmd, expect = () => true) => {
		const t = Date.now();
		const r = await vm.exec("sh", ["-c", cmd], { user: "root" });
		const out = r.stdout.trim();
		check(name, r.exitCode === 0 && expect(out), out.slice(0, 300), Date.now() - t);
		return out;
	};
	const memory = () => {
		let status;
		try {
			status = readFileSync("/proc/self/status", "utf8");
		} catch {
			return `rss ${Math.round(process.memoryUsage().rss / 1048576)} MiB`;
		}
		const kb = (k) => Number(status.match(new RegExp(`^${k}:\\s+(\\d+)`, "m"))?.[1] ?? 0);
		return `rss ${Math.round(kb("VmRSS") / 1024)} MiB, peak ${Math.round(kb("VmHWM") / 1024)} MiB`;
	};
	// Waits for the VM to end, then lets the engine release its memory
	// before the next one is allocated.
	const ended = async (vm, name, expectKind, trigger) => {
		const t = Date.now();
		trigger().catch(() => {});
		const e = await vm.exited;
		check(name, e.kind === expectKind, `${e.kind} ${e.code} ${e.reason}`, Date.now() - t);
		await new Promise((r) => setTimeout(r, 1000));
	};

	let vm = await bootVm("createKernel");
	check("memory after boot", true, memory());
	await run(vm, "uname", "uname -a", (o) => o.includes("aarch64"));
	await run(vm, "alpine-release", "cat /etc/alpine-release", (o) => o === "3.24.4");
	await run(vm, "root-overlay", "mount | grep ' / '", (o) => o.startsWith("overlay") && o.includes("/kw/distro"));

	// Measurements (section 12, M1).
	await run(vm, "workload sort 20000", "seq 20000 | sort -r | head -1", (o) => o === "9999");
	const stats = vm.stats();
	check("stats", true, JSON.stringify({ compileMs: Math.round(stats.compileMs), uptimeMs: Math.round(stats.uptimeMs), jit: stats.jit }));
	await run(vm, "workload 96 MiB in /tmp", "dd if=/dev/zero of=/tmp/z bs=1M count=96 2>&1 | tail -1; rm /tmp/z");
	check("memory after workload", true, memory());

	// Lifecycle: a clean poweroff, then a guest panic, each followed by a fresh boot.
	await ended(vm, "poweroff", "halt", () => vm.exec("poweroff", [], { user: "root" }));
	vm = await bootVm("reboot after halt");
	await run(vm, "uname after halt", "uname -m", (o) => o === "aarch64");
	await ended(vm, "guest panic", "panic", () => vm.exec("sh", ["-c", "echo c > /proc/sysrq-trigger"], { user: "root" }));
	vm = await bootVm("reboot after panic");
	await run(vm, "uname after panic", "uname -m", (o) => o === "aarch64");
	check("memory at end", true, memory());
}
