#!/usr/bin/env bash
# Mints a short-lived GitHub App installation token for `gh` (al-alice-agent[bot]).
# Reads GH_APP_ID / GH_APP_INSTALLATION_ID from $GH_APP_CONFIG_DIR/gh-app.env
# and the private key from $GH_APP_CONFIG_DIR/gh-app.pem.
# Usage: GH_TOKEN="$(scripts/gh-app-token.sh)" gh pr list
# Never run bare in a terminal or log its stdout.
set -euo pipefail

CONFIG_DIR="${GH_APP_CONFIG_DIR:-$HOME/.config/al-mobile-runtime}"
ENV_FILE="$CONFIG_DIR/gh-app.env"
PEM_FILE="$CONFIG_DIR/gh-app.pem"

if [ ! -f "$ENV_FILE" ] || [ ! -f "$PEM_FILE" ]; then
  echo "error: missing $ENV_FILE or $PEM_FILE" >&2
  exit 1
fi

exec node - "$ENV_FILE" "$PEM_FILE" <<'NODE'
const fs = require("fs");
const crypto = require("crypto");

const [, , envFile, pemFile] = process.argv;
const env = {};
for (const raw of fs.readFileSync(envFile, "utf8").split(/\r?\n/)) {
  const line = raw.trim();
  if (!line || line.startsWith("#")) continue;
  const idx = line.indexOf("=");
  if (idx === -1) continue;
  env[line.slice(0, idx).trim()] = line.slice(idx + 1).trim();
}

const appId = env.GH_APP_ID;
const installId = env.GH_APP_INSTALLATION_ID;
if (!appId || !installId) {
  console.error("error: GH_APP_ID and GH_APP_INSTALLATION_ID must be set in gh-app.env");
  process.exit(1);
}

const pem = fs.readFileSync(pemFile, "utf8");
const b64u = (s) => Buffer.from(s).toString("base64url");
const now = Math.floor(Date.now() / 1000);
const header = b64u(JSON.stringify({ alg: "RS256", typ: "JWT" }));
const payload = b64u(JSON.stringify({ iat: now - 60, exp: now + 540, iss: appId }));
const sig = crypto.sign("RSA-SHA256", Buffer.from(`${header}.${payload}`), pem).toString("base64url");
const jwt = `${header}.${payload}.${sig}`;

(async () => {
  const res = await fetch(
    `https://api.github.com/app/installations/${installId}/access_tokens`,
    {
      method: "POST",
      headers: {
        Authorization: `Bearer ${jwt}`,
        Accept: "application/vnd.github+json",
        "User-Agent": "al-mobile-runtime",
      },
    }
  );
  const data = await res.json();
  if (!res.ok || !data.token) {
    console.error(`error: failed to mint installation token (${res.status}): ${data.message || "unknown"}`);
    process.exit(1);
  }
  process.stdout.write(data.token);
})().catch((err) => {
  console.error(`error: ${err.message}`);
  process.exit(1);
});
NODE
