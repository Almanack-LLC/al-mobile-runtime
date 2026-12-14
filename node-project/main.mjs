// Bootstrap of the embedded Node (openspec/specs/node-host/spec.md).
// Imports nothing else statically, so the environment below is in place
// before any dependency reads it.
import { chmodSync, readFileSync, renameSync, unlinkSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import module from "node:module";
import path from "node:path";
import tls from "node:tls";

const args = Object.fromEntries(
	process.argv.slice(2).filter((a) => a.startsWith("--")).map((a) => {
		const i = a.indexOf("=");
		return i < 0 ? [a.slice(2), "true"] : [a.slice(2, i), a.slice(i + 1)];
	}),
);
for (const name of ["token", "nonce", "run-dir", "tmp-dir", "home"]) {
	if (!args[name]) throw new Error(`missing --${name}`);
}

process.env.TMPDIR = args["tmp-dir"];
process.env.HOME = args.home;
if (args["compile-cache"]) module.enableCompileCache(args["compile-cache"]);
if (args.ca) tls.setDefaultCACertificates([...tls.getCACertificates("bundled"), readFileSync(args.ca, "utf8")]);

function writeReady(record) {
	const file = path.join(args["run-dir"], "ready.json");
	const tmp = `${file}.tmp`;
	writeFileSync(tmp, JSON.stringify({ nonce: args.nonce, pid: process.pid, ...record }));
	renameSync(tmp, file);
}

const bridge = { fatal: null, onFatal: [] };
function enterFatal(code, err) {
	if (bridge.fatal) return;
	const message = String(err?.message ?? err).slice(0, 200);
	bridge.fatal = { code, message };
	console.error(`[node-host] fatal ${code}: ${message}`);
	for (const f of bridge.onFatal) f(bridge.fatal);
}
process.on("uncaughtException", (err) => enterFatal("uncaught_exception", err));
process.on("unhandledRejection", (err) => enterFatal("unhandled_rejection", err));

const sockPath = path.join(args["run-dir"], "bridge.sock");
try {
	unlinkSync(sockPath);
} catch {}

const server = createServer();
await new Promise((resolve, reject) => {
	server.once("error", reject);
	server.listen(sockPath, resolve);
});
chmodSync(sockPath, 0o600);

try {
	const { start } = await import("./src/app.mjs");
	await start({ server, token: args.token, bridge });
} catch (err) {
	writeReady({ error: { code: "import_failed", message: String(err?.message ?? err).slice(0, 200) } });
	throw err;
}
writeReady({ socket: sockPath });
