#!/usr/bin/env bash
# Fail-closed `gh` wrapper authenticated as the `al-alice-agent` GitHub App.
# Reads GH_APP_ID / GH_APP_INSTALLATION_ID from $GH_APP_CONFIG_DIR/gh-app.env
# and the private key from $GH_APP_CONFIG_DIR/gh-app.pem.
# Never prints the private key, JWT, or minted token. Exits non-zero without
# invoking `gh` if token minting fails.
#
# Security: run only a trusted copy (from `origin/main` or an owner-maintained
# copy outside the repo); never execute a modified copy from an unreviewed PR.
set +x
set -euo pipefail

if [ "$#" -eq 0 ]; then
  echo "usage: scripts/gh-app.sh <gh-args...>" >&2
  exit 2
fi

CONFIG_DIR="${GH_APP_CONFIG_DIR:-$HOME/.config/al-mobile-runtime}"
ENV_FILE="$CONFIG_DIR/gh-app.env"
PEM_FILE="$CONFIG_DIR/gh-app.pem"

if [ ! -f "$ENV_FILE" ] || [ ! -f "$PEM_FILE" ]; then
  echo "error: missing $ENV_FILE or $PEM_FILE" >&2
  exit 1
fi

exec node - "$ENV_FILE" "$PEM_FILE" "$@" <<'NODE'
const fs = require("fs");
const crypto = require("crypto");
const { spawnSync } = require("child_process");

const [, , envFile, pemFile, ...ghArgs] = process.argv;
const env = {};
for (const raw of fs.readFileSync(envFile, "utf8").split(/\r?\n/)) {
  const line = raw.trim();
  if (!line || line.startsWith("#")) continue;
  const idx = line.indexOf("=");
  if (idx === -1) continue;
  env[line.slice(0, idx).trim()] = line.slice(idx + 1).trim();
}

const appId = env.GH_APP_ID || "";
const installId = env.GH_APP_INSTALLATION_ID || "";
if (!/^\d+$/.test(appId) || !/^\d+$/.test(installId)) {
  console.error("error: GH_APP_ID and GH_APP_INSTALLATION_ID must be decimal integers in gh-app.env");
  process.exit(1);
}

let pem;
try {
  pem = fs.readFileSync(pemFile, "utf8");
} catch (err) {
  console.error(`error: failed to read private key: ${err.message}`);
  process.exit(1);
}

const b64u = (s) => Buffer.from(s).toString("base64url");
const now = Math.floor(Date.now() / 1000);
const header = b64u(JSON.stringify({ alg: "RS256", typ: "JWT" }));
const payload = b64u(JSON.stringify({ iat: now - 60, exp: now + 540, iss: appId }));
let sig;
try {
  sig = crypto.sign("RSA-SHA256", Buffer.from(`${header}.${payload}`), pem).toString("base64url");
} catch (err) {
  console.error(`error: failed to sign JWT: ${err.message}`);
  process.exit(1);
}
const jwt = `${header}.${payload}.${sig}`;

const timeoutMs = Number(process.env.GH_APP_TIMEOUT_MS || "15000");

(async () => {
  const res = await fetch(
    `https://api.github.com/app/installations/${installId}/access_tokens`,
    {
      method: "POST",
      redirect: "error",
      signal: AbortSignal.timeout(Number.isFinite(timeoutMs) && timeoutMs > 0 ? timeoutMs : 15000),
      headers: {
        Authorization: `Bearer ${jwt}`,
        Accept: "application/vnd.github+json",
        "Content-Type": "application/json",
        "User-Agent": "al-mobile-runtime",
      },
      body: JSON.stringify({
        repositories: ["al-mobile-runtime"],
        permissions: {
          contents: "read",
          issues: "write",
          pull_requests: "write",
          metadata: "read",
        },
      }),
    }
  );
  const raw = await res.text();
  if (!res.ok) {
    console.error(`error: failed to mint installation token (status ${res.status}: http_error)`);
    process.exit(1);
  }
  let data = null;
  try {
    data = JSON.parse(raw);
  } catch {
    console.error(`error: failed to mint installation token (status ${res.status}: invalid_json)`);
    process.exit(1);
  }
  const token = data && typeof data.token === "string" ? data.token : "";
  if (!token || /[\s\x00-\x1f\x7f]/.test(token)) {
    console.error(`error: failed to mint installation token (status ${res.status}: invalid_token)`);
    process.exit(1);
  }

  const childEnv = { ...process.env, GH_TOKEN: token };
  delete childEnv.GITHUB_TOKEN;
  const child = spawnSync("gh", ghArgs, { stdio: "inherit", env: childEnv });
  if (child.error) {
    console.error(`error: failed to launch gh: ${child.error.message}`);
    process.exit(1);
  }
  process.exit(child.status ?? 1);
})().catch((err) => {
  const category = err && err.name === "TimeoutError" ? "timeout" : "network_error";
  console.error(`error: failed to mint installation token (${category})`);
  process.exit(1);
});
NODE
