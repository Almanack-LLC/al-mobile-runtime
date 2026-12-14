# Design: M3 — Unix-socket local bridge and Wisp guest network

## 1. Local bridge over Unix domain socket (PR A)

- **Socket path & permissions**: Node listens on `<run-dir>/bridge.sock` (inside `<noBackupFilesDir>/node/run/`, ~72 bytes on Android, well below Linux's 108-byte `sun_path` limit) and sets mode `0600` (`chmodSync`) immediately after `listen()` resolves. `run/` is deleted by Rust before starting Node.
- **Readiness handshake**: `node-project/main.mjs` writes `run/ready.json` (temp + rename) with `{ nonce, pid, socket }` instead of `port`. Rust verifies `nonce` and `socket`, caches `{ socket, token }` in `MACHINE` state, and returns `{ "socket": "..." }` to TSX — the token stays in Rust memory and is never handed to QuickJS.
- **Framing**: Newline-delimited UTF-8 JSON (`\n` terminated) over the Unix stream socket, max 64 KiB per incoming line (larger lines close the connection). `ws` is no longer used for the local bridge.
- **Authentication**: Defense-in-depth on top of `0600` app-private filesystem permissions. Immediately after connecting `UnixStream::connect(socket)`, Rust writes `{"t":"auth","token":"<token>"}\n`. Node validates the first frame's `t === "auth"` and compares `token` using `crypto.timingSafeEqual` on equal-length UTF-8 buffers. Any other first frame or bad token receives `{"t":"error","code":"unauthorized","message":"unauthorized"}\n` and the socket is destroyed without sending `hello`.
- **Rust nshm bridge API (`app/ext/node-host`)**:
  - `NodeHost.start() -> Promise<string>`: starts Node once per process, resolves `{"socket":"..."}`.
  - `NodeHost.connect() -> Promise<void>`: opens a fresh `UnixStream` to `bridge.sock`, sends the `auth` line, and replaces any prior Rust-side stream handle (closing the old stream so any blocked `read()` returns EOF).
  - `NodeHost.read() -> Promise<Option<String>>`: reads one NDJSON line (bounded to 64 KiB + `\n`) from the active stream's reader half on a `blocking` thread; returns `None` (`null` in JS) on EOF/disconnect.
  - `NodeHost.write(line: String) -> Promise<void>`: validates `line.len() <= 64 KiB` and no embedded `\n`/`\r`, then writes `line + "\n"` to the active stream's writer half on a `blocking` thread.
  - `NodeHost.close() -> Promise<void>`: shuts down and drops the active stream.
- **Backpressure**: `node-project/src/bridge.mjs` checks `client.writableLength > HIGH_WATER` (1 MiB) before reading the next chunk from each PTY stream, polling every 20 ms until drained.
- **Testability**: `node-project/src/bridge.mjs` accepts any `net.Server` (e.g., a Unix socket in `os.tmpdir()`) plus injected `bootVm` / `checkSupport` / `diag` hooks, enabling fast, deterministic host-side `node --test` suites in `node-project/test/bridge.test.mjs` run by `mise run test` and CI.

## 2. Guest networking over Wisp (PR B)

- `createKernel()` receives `net: wispBackend(wispUrl, { headers: { Authorization: ... } })` when configured, never `directBackend()`.
- Host-side tests run `@mercuryworkshop/wisp-js` on loopback to verify accepted and rejected `Authorization` headers before device testing.
