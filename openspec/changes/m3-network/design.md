# Design: M3 — Unix-socket local bridge and Wisp guest network

## 1. Local bridge over Unix domain socket (PR A)

- **Socket path & permissions**: Node listens on `<run-dir>/bridge.sock` (inside `<noBackupFilesDir>/node/run/`, ~72 bytes on Android, well below Linux's 108-byte `sun_path` limit) and sets mode `0600` (`chmodSync`) immediately after `listen()` resolves. `run/` is deleted by Rust before starting Node.
- **Readiness handshake**: `node-project/main.mjs` writes `run/ready.json` (temp + rename) with `{ nonce, pid, socket }` instead of `port`. Rust verifies `nonce` and `socket`, caches `{ socket, token }` in `MACHINE` state, and returns `{ "socket": "..." }` to TSX — the token stays in Rust memory and is never handed to QuickJS.
- **Framing**: Newline-delimited UTF-8 JSON (`\n` terminated) over the Unix stream socket, max 64 KiB UTF-8 bytes per frame in both directions (both live `out` and `attach` replay are chunked at valid UTF-16 code-point boundaries to stay ≤ 64 KiB per JSON line). Lines exceeding 64 KiB or EOF before `\n` close the connection. `ws` is no longer used for the local bridge.
- **Authentication**: Defense-in-depth on top of `0600` app-private filesystem permissions. Immediately after connecting `UnixStream::connect(socket)`, Rust writes `{"t":"auth","token":"<token>"}\n`. Node validates the first frame's `t === "auth"` and compares `token` using `crypto.timingSafeEqual` on equal-length UTF-8 buffers. Any other first frame or bad token receives `{"t":"error","code":"unauthorized","message":"unauthorized"}\n` and the socket is destroyed without sending `hello`.
- **Capabilities**: `app/nsh.json` keeps an explicit `"capabilities": { "network": { "http": [] } }` block (NSH v0.9.0 defaults an absent `capabilities` declaration to broad access) so TSX has zero network grants while `NodeHost` communicates over `bridge.sock`.
- **Rust nshm bridge API (`app/ext/node-host`)**:
  - `NodeHost.start() -> Promise<string>`: starts Node once per process, resolves `{"socket":"..."}`.
  - `NodeHost.connect() -> Promise<void>`: opens a fresh `UnixStream` to `bridge.sock` (with a 5 s write timeout), sends the `auth` line, spawns a dedicated FIFO writer thread fed by a bounded `sync_channel(1024)` tied to this connection ID, and keeps a separate `shutdown_handle` clone for lock-free teardown. Replaces and tears down any prior connection.
  - `NodeHost.read() -> Promise<Option<String>>`: reads one LF-terminated NDJSON line (bounded to 64 KiB) from the active stream's reader half on a `blocking` thread; returns `None` (`null` in JS) on clean EOF, or tears down only that connection on oversized line or unexpected EOF before LF.
  - `NodeHost.write(line: String) -> Promise<void>`: validates `line.len() <= 64 KiB` and no embedded `\n`/`\r`, then enqueues synchronously into the active connection's bounded FIFO channel so keystrokes and Enter preserve submission order and never bleed across reconnects.
  - `NodeHost.close() -> Promise<void>`: takes the active connection and tears it down lock-free via `shutdown_handle`.
- **Backpressure**: `node-project/src/bridge.mjs` checks `client.writableLength > HIGH_WATER` (1 MiB) before reading the next chunk from each PTY stream, polling every 20 ms until drained.
- **Testability**: `node-project/src/bridge.mjs` accepts any `net.Server` (e.g., a Unix socket in `os.tmpdir()`) plus injected `bootVm` / `checkSupport` / `diag` hooks, enabling fast, deterministic host-side `node --test` suites in `node-project/test/bridge.test.mjs` run by `mise run test` and CI.

## 2. Guest networking over Wisp (PR B)

- `createKernel()` receives `net: wispBackend(wispUrl, { headers: { Authorization: ... } })` when configured, never `directBackend()`.
- Host-side tests run `@mercuryworkshop/wisp-js` on loopback to verify accepted and rejected `Authorization` headers before device testing.
