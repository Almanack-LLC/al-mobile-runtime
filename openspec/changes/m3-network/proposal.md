# Proposal: M3 — Unix-socket local bridge and Wisp guest network

## Milestone

Milestone **M3 (Network)** (`docs/architecture.md` sections 6.1, 9, and 12).

## Why

1. Before any build carries real network credentials, the local TSX ↔ Node bridge must stop listening on a loopback TCP port (`127.0.0.1`) that other apps on the device can reach (`local-bridge` spec, *Hermetic builds only*). Replacing loopback TCP with an app-private Unix domain socket bridged through the Rust `node-host` nshm also eliminates the Android 9+ cleartext-traffic risk (R8) and removes the `127.0.0.1` network capability from `app/nsh.json`.
2. M3 proves guest networking over `wispBackend` with device authentication (`Authorization` header) against a test Wisp server, without ever using `directBackend()` in production builds.

## What changes (delivered as two PRs under this change)

- **PR A (`feat/m3-unix-socket-bridge`)**:
  - Replace the loopback HTTP/WebSocket server in `node-project/` with a `node:net` Unix domain socket (`<run-dir>/bridge.sock`, mode `0600`) carrying newline-delimited JSON (NDJSON) frames authenticated with the per-launch 256-bit token (`timingSafeEqual`).
  - Expose `NodeHost.connect()`, `NodeHost.read()`, `NodeHost.write(line)`, and `NodeHost.close()` from `app/ext/node-host`, keeping the per-launch token inside Rust instead of passing it to QuickJS/TSX.
  - Switch `app/App.tsx` from the NSH `websocket` module to `NodeHost` and remove the `127.0.0.1` network capability from `app/nsh.json`.
  - Extract the Node bridge protocol handler into a testable module (`node-project/src/bridge.mjs`), add host-side `node --test` unit tests covering auth, framing, replacement, sessions, validation, backpressure, and fatal state, and wire `node --test` into `mise.toml` and `.github/workflows/ci.yml`.
- **PR B (`feat/m3-wisp-network`)**:
  - Configure `createKernel()` to pass `wispBackend` with an `Authorization` handshake header when a Wisp URL/token is supplied (never `directBackend()`).
  - Add host-side tests against a local `@mercuryworkshop/wisp-js` test server covering both accepted and rejected `Authorization` headers, and verify guest `wget`/`ssh` on the reference device.

## Out of scope

- Production Wisp proxy, recording bastion, and target-host controls (owner item O4).
- M4 client audit stream and step events.
- M5 multi-session UI, byte-offset reattach/`gap`, 5-minute retention grace period, foreground service, and persistent data disk.
- Switching away from digidem's pinned `v24.20.0-0` `libnode.so` zip (owner confirmed on 2026-12-14 to continue using it for M3).
