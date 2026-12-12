// The application side of the embedded Node: the local bridge (protocol v1,
// docs/architecture.md section 6) and, for M0/M1, the runtime and boot checks.
import { writeFileSync, unlinkSync } from "node:fs";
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
	let t = Date.now();
	let vm;
	for (const memoryMiB of MEMORY_MIB) {
		try {
			vm = await createKernel({
				distro: DISTRO,
				memoryMiB,
				onProgress: (p) => send({ t: "boot", stage: p.stage }),
			});
			check("createKernel", true, `memoryMiB ${memoryMiB}`, Date.now() - t);
			break;
		} catch (err) {
			check("createKernel", false, `memoryMiB ${memoryMiB}: ${String(err?.message ?? err).slice(0, 200)}`, Date.now() - t);
			if (memoryMiB === MEMORY_MIB.at(-1)) throw err;
			t = Date.now();
		}
	}
	state.vm = { state: "ready" };
	send({ t: "hello", v: 1, vm: state.vm, sessions: [] });

	vm.exited.then((e) => {
		state.vm = { state: "exited", exit: { kind: e.kind, code: e.code, reason: e.reason } };
		send({ t: "exited", kind: e.kind, code: e.code, reason: e.reason });
	});

	const run = async (name, cmd, expect) => {
		t = Date.now();
		const r = await vm.exec("sh", ["-c", cmd], { user: "root" });
		const out = r.stdout.trim();
		check(name, r.exitCode === 0 && expect(out), out.slice(0, 300), Date.now() - t);
	};
	await run("uname", "uname -a", (o) => o.includes("aarch64"));
	await run("alpine-release", "cat /etc/alpine-release", (o) => o === "3.24.4");
	await run("root-overlay", "mount | grep ' / '", (o) => o.startsWith("overlay") && o.includes("/kw/distro"));
	check("rss", true, `${Math.round(process.memoryUsage().rss / 1048576)} MiB`);
}
