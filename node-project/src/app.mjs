// The application side of the embedded Node: wires unkernel + M1 self-test
// onto the Unix-socket local bridge (node-project/src/bridge.mjs).
import { readFileSync, unlinkSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import v8 from "node:v8";
import { checkSupport, createKernel } from "unkernel";
import { createBridge } from "./bridge.mjs";

const DISTRO = path.join(import.meta.dirname, "..", "distro", "alpine.erofs");
// A 32-bit app process may not have room for one large contiguous wasm
// memory (the same size works in a plain executable), so step down (R13).
const MEMORY_MIB = [384, 256, 192, 128];

export async function start({ server, token, bridge }) {
	const diag = runtimeDiag();
	console.log(`[node-host] diag ${JSON.stringify(diag)}`);

	const bootVm = async (label, { onProgress, check }) => {
		let t = Date.now();
		for (const memoryMiB of MEMORY_MIB) {
			try {
				const vm = await createKernel({
					distro: DISTRO,
					memoryMiB,
					onProgress,
				});
				check(label, true, `memoryMiB ${memoryMiB}`, Date.now() - t);
				return vm;
			} catch (err) {
				check(label, false, `memoryMiB ${memoryMiB}: ${String(err?.message ?? err).slice(0, 200)}`, Date.now() - t);
				if (memoryMiB === MEMORY_MIB.at(-1)) throw err;
				t = Date.now();
			}
		}
	};

	const selftest = async (rid, { state, check, bootVm: runBoot, attachVm, send }) => {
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
		const vm1 = await runBoot("reboot after halt", { onProgress: (p) => send({ t: "boot", stage: p.stage }), check });
		attachVm(vm1);
		await run("uname after halt", "uname -m", (o) => o === "aarch64");
		await ended("guest panic", "panic", (vm) => vm.exec("sh", ["-c", "echo c > /proc/sysrq-trigger"], { user: "root" }));
		const vm2 = await runBoot("reboot after panic", { onProgress: (p) => send({ t: "boot", stage: p.stage }), check });
		attachVm(vm2);
		await run("uname after panic", "uname -m", (o) => o === "aarch64");
		check("memory at end", true, memory());
		send({ t: "selftest_done", rid });
	};

	createBridge({
		server,
		token,
		bridge,
		bootVm,
		checkSupport,
		diag,
		selftest,
	});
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
