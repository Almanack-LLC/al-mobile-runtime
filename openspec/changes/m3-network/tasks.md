# Tasks: M3 — Unix-socket local bridge and Wisp guest network

## PR A: Unix-socket local bridge + host tests (`feat/m3-unix-socket-bridge`)

- [x] 1.1 Create OpenSpec change `m3-network` (`proposal.md`, `design.md`, delta specs, `tasks.md`) and validate with `openspec validate m3-network --strict`.
- [x] 1.2 Extract `node-project/src/bridge.mjs` implementing NDJSON framing over a `node:net` Unix socket with `timingSafeEqual` `auth` handshake, 64 KiB frame cap, one-client replacement, session lifecycle, `writableLength` backpressure, and fatal state.
- [x] 1.3 Update `node-project/main.mjs` and `node-project/src/app.mjs` to listen on `<run-dir>/bridge.sock` (`chmod 0600`), write `socket` in `ready.json`, and wire `bridge.mjs` (no loopback TCP listener).
- [x] 1.4 Update `app/ext/node-host/src/android.rs` and `app/ext/node-host/src/lib.rs` to retain the per-launch token in Rust, wait for `socket` in `ready.json`, and expose `NodeHost.connect()`, `NodeHost.read()`, `NodeHost.write(line)`, and `NodeHost.close()` over `UnixStream`.
- [x] 1.5 Update `app/App.tsx` to use `NodeHost` instead of `websocket`, and remove the `127.0.0.1` network capability from `app/nsh.json`.
- [x] 1.6 Add `node-project/test/bridge.test.mjs` using `node --test` covering auth rejection/acceptance, oversized frame rejection, client replacement, session open/in/out/resize/attach/close, validation errors, backpressure, and fatal state. Wire `mise run test` into `mise.toml` and `.github/workflows/ci.yml`.
- [x] 1.7 Run `mise run check-env`, `mise run test`, `mise run cargo-check`, `mise run nsh-check`, and `mise run package`.
- [x] 1.8 **Device check (PR A):** Install the built APK on Lenovo StarView (Android 8.1 / API 27, `armeabi-v7a`, `lenovo-starview.taila80d32.ts.net:5555`), verify terminal input/output/resize works end to end over `bridge.sock`, verify no loopback TCP listener is bound by the app process, and record commit SHA, APK SHA-256, device, and Android version in `docs/milestones/m3.md`.

## PR B: Wisp guest networking (`feat/m3-wisp-network`)

- [ ] 2.1 Wire `wispBackend` with `Authorization` handshake header into `createKernel()` (never `directBackend()`).
- [ ] 2.2 Add host-side `node --test` coverage against a local `@mercuryworkshop/wisp-js` test server for accepted and rejected `Authorization` headers.
- [ ] 2.3 **Device check (PR B):** Verify guest `wget`/`ssh` through a test Wisp server on Lenovo StarView (Android 8.1 / API 27, `armeabi-v7a`), confirm unauthorized requests are rejected, update `docs/milestones/m3.md` and `docs/architecture.md` §13 (R8), and archive `m3-network`.
