# al-mobile-runtime: architecture

Status: design, 2026-12-12. Reviewed by two agents (agy, Codex) with
consensus on everything except the owner items in section 13.2. Nothing has
been built yet. Every claim is marked as one of:

- **[verified]**: checked against source, documentation, a binary or a test
  run, with the reference given. Section 15 records the tests run so far;
  none of them ran on Android.
- **[unverified]**: expected but not yet tested. Milestones (section 12)
  turn these into verified facts or into design changes.
- **[decision]**: a choice made for this project.

## 1. Purpose

al-mobile-runtime is an Android app that carries a real Linux machine and uses
it as an operations console ("jump box"): the operator runs `ssh`, `kubectl`,
`ansible` and similar tools inside that machine to operate external servers
and clusters. Every operation step must be logged.

The Linux machine is [unkernel](https://github.com/pithings/unkernel): a real
Linux kernel compiled to WebAssembly, with unmodified aarch64 (arm64) Linux
user space (Alpine, Debian packages) executed by an aarch64 CPU emulator
(kwemu) linked into the kernel. unkernel needs a JavaScript host with
WebAssembly and JSPI (`WebAssembly.Suspending`). On Android that host is
Node.js, embedded through Almanack's fork of nodejs-mobile. The UI is built
with [Native Shell (NSH)](https://nsh.dev) and packaged with `nsh package`.

Scope of the proof of concept (PoC, M0 to M2): **Android `armeabi-v7a`**, the
ABI of the reference device (section 13.2), which runs a 32-bit kernel and
cannot execute arm64 code. `arm64-v8a` is added when a 64-bit device is
available; nodejs-mobile and NSH ship both. iOS is out of scope (section 11).
API 26 is NSH's packaging floor, not yet a product commitment; the supported
device range is an owner decision (section 13.2).

## 2. Background: why these pieces

| Need | Choice | Why |
|---|---|---|
| A real Linux with real `fork`, MMU, ext4, TCP/IP, and the distributions' own arm64 packages | unkernel | The kernel is compiled to wasm (fast syscalls, real page tables); user programs are unmodified aarch64 binaries, so Alpine `apk` and Debian `apt` packages run as they are. [verified: unkernel README] |
| A JS engine with WebAssembly and JSPI on Android | Node.js 24 via nodejs-mobile (Almanack fork) | unkernel requires `node >= 24` (`package.json` `engines`) and checks JSPI with a real suspend/resume round trip (`js/core/support.ts`). On Android, V8 keeps its JIT and native WebAssembly. Upstream Node 24.20.0 (the same V8 13.6 as the pinned nodejs-mobile) has JSPI without flags and runs unkernel (section 15.1); so does nodejs-mobile's `armeabi-v7a` build on the reference device, started from a plain executable (section 15.2). [verified; inside the NSH app: unverified] |
| Native UI, terminal, packaging without Gradle | NSH (`nsh package`) | NSH has a `Terminal` element (`nsh/base`), native WebSocket, Rust extensions (nshm), and packages an APK with the SDK build tools. [verified: nsh.dev docs] |

**The NSH UI cannot run unkernel itself.** NSH runs TSX on QuickJS, which has
no WebAssembly. unkernel runs in the embedded Node; the NSH UI talks to it over
a local channel (section 6). [verified: nsh.dev "Global APIs"]

Rejected alternatives, for the record:

- **React Native / Hermes**: the Hermes build shipped with React Native 0.86.3
  has no `WebAssembly` global; Hermes WebAssembly exists only as an
  unreleased preview. [verified by a third-party report for that build; see
  references]
- **Android WebView host**: possible (Chrome 137+ has JSPI), but it changes the
  network, auth and storage design (browser WebSockets cannot set headers, no
  raw sockets). Not a fallback: **if M1 fails, the project is abandoned**
  (owner decision, 2026-12-12; section 12).

## 3. Architecture overview

```
┌──────────────────────────── Android app (built by `nsh package`) ────────────────────────────┐
│                                                                                              │
│  NSH UI (TSX on QuickJS)                                                                     │
│    App.tsx: <Terminal> (nsh/base), step UI                                                   │
│    import { NodeHost } from "node-host"   ──► Rust nshm (ext/node-host)                      │
│       │                                        - resolves app dirs through JNI               │
│       │                                        - extracts the Node bundle from APK assets    │
│       │                                        - dlopen("libnode.so"), node::Start on a      │
│       │                                          dedicated thread (once per process)         │
│       │                                        - generates token and launch nonce            │
│       │ ws://127.0.0.1:<port>  (Authorization: Bearer <token>)   [M0-M2 only, section 6.1]   │
│       ▼                                                                                      │
│  Node.js 24 (libnode.so, nodejs-mobile)                                                      │
│    bundle/main.mjs (bootstrap) → src/app.mjs                                                 │
│      - WebSocket listener first, then createKernel() → unkernel.wasm (kernel + kwemu)        │
│      - one pty per terminal session (vm.spawn)                                               │
│      - from M3: guest network via wispBackend("wss://<server>/wisp/")                        │
│      - from M4: client audit stream (ordered, hash-chained) → server                         │
│           │                                                                                  │
│           ▼  guest: ssh / kubectl / ansible (aarch64 binaries, Alpine image)                 │
└───────────┼──────────────────────────────────────────────────────────────────────────────────┘
            │ WSS (Wisp v1)                                HTTPS (audit events, step API)
            ▼                                              ▼
   ┌────────────────────────── Almanack server side (not in this repo) ─────────────────────────┐
   │ Wisp proxy (allow-list: bastion only) → recording bastion → target hosts (auditd/eBPF)    │
   │ Step orchestration: approvals, short-lived step-bound credentials, authoritative log      │
   │ Append-only, tamper-evident log storage                                                   │
   └───────────────────────────────────────────────────────────────────────────────────────────┘
```

M0 to M2 are hermetic: no guest network, no Wisp, no audit endpoint, no
external infrastructure. Wisp enters at M3 and the audit stream at M4.
[decision]

## 4. Components

### 4.1 NSH app (TSX)

- Entry `App.tsx`, modules in `src/`. Terminals use `<Terminal>` from
  `nsh/base`: `onData` → input, `onResize` → `cols`/`rows`, `ref.write(text)`
  ← output. NSH's terminal sends only committed IME text. [verified: nsh.dev
  `elements/terminal`]
- Connects to Node with the `websocket` standard module (`connect(url,
  { headers })`), which can send an `Authorization` header on native hosts;
  the global `WebSocket` cannot set headers. [verified: nsh.dev
  `modules/standard-modules`]
- `nsh.json` grants the local WebSocket. NSH's `http[].port` is a fixed
  number (missing = any port) and Node listens on an ephemeral port, so the
  grant omits the port and the token protects the channel. [verified: nsh.dev
  `docs/sandbox-and-capabilities`; decision]

  ```json
  {
    "dependencies": { "node-host": { "path": "ext/node-host" } },
    "capabilities": {
      "network": {
        "http": [{ "host": "127.0.0.1", "methods": ["GET"], "schemes": ["ws"] }]
      }
    },
    "android": { "allowBackup": false }
  }
  ```

- Whether NSH's native WebSocket on Android is subject to Android's cleartext
  policy is [unverified]. NSH documents `android.usesCleartextTraffic` for
  `fetch` only. M2 tests `ws://127.0.0.1` without it; if blocked, move to the
  Unix socket (section 6.1) rather than enabling cleartext app-wide.
- Limits that matter on Android [verified: nsh.dev standard modules]:
  `fs/promises` is unavailable on Android (`ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`);
  `process.spawn` works on desktops only; at most 32 WebSockets per VM and
  8 MiB per message. Files and native calls go through the Rust nshm.

### 4.2 Rust nshm `ext/node-host`

An nshm crate in `ext/node-host` with `#[native_module("node-host")]`,
exporting a module `NodeHost` with `start(): Promise<string>` (JSON
`{port, token}`) to TSX. [verified: nsh.dev `docs/nshm`, the `ext/` layout and
the `#[module]` pattern; exact macro and task APIs come from NSH 0.9.0]

**Directories** [decision]. Resolved by Rust through JNI, using the `JavaVM`
and application `Context` from `ndk_context::android_context()` (NSH
initializes `ndk-context`; never call `initialize_android_context`)
[verified: nsh.dev `docs/android`]:

| Purpose | Location |
|---|---|
| Extracted bundle | `getNoBackupFilesDir()/node/bundle-<sha256>/` |
| Per-launch handshake | `getNoBackupFilesDir()/node/run/` |
| Device-bound state (later: keys, data disks) | `getNoBackupFilesDir()/…` |
| `TMPDIR`, V8 compile cache | `getCacheDir()/node-tmp/`, `getCacheDir()/node-compile-cache/` |

`getFilesDir()` is not used: it is included in auto-backup.

**Startup state machine** [decision]:
`Idle → Starting(attempt) → Ready | Idle (retryable failure) | Fatal`.

- Concurrent callers (and a recreated activity) await the same in-flight
  attempt and receive the same result.
- Each attempt holds a generation number. Only the current generation may
  call `node::Start` or publish readiness; that check and the transition to
  "starting Node" are one atomic step.
- An attempt has a 60 s deadline. When it passes, the waiters get a
  retryable timeout, but the machine stays in `Starting` until the old worker
  finishes; a new attempt begins only after that. A fenced-off worker
  discards its result.
- Failures before `node::Start` is called (extraction, storage, JNI) are
  retryable: the attempt settles for its waiters and the machine returns to
  `Idle`.
- Once `node::Start` has been called, the only outcomes are `Ready` or
  `Fatal`. `Fatal` is permanent: Node cannot run twice in one process
  [verified: fork `docs/FAQ.md`], and the UI asks for an app restart.

**Steps of an attempt**:

1. **Extract the bundle** if `bundle-<sha256>/` does not exist. The bundle is
   one asset, `nodejs-project.tar` (Android's `AAssetDir` does not list
   subdirectories), opened through JNI (`context.getAssets()`). Its SHA-256,
   written by `scripts/build-aar.sh` as a separate asset, names the target
   directory, so same-version development installs re-extract when the
   content changes. Extract into a temp directory and rename it into place
   only when complete; an interrupted extraction is never used. On low
   storage, fail (retryable) and keep the previous bundle.
2. **Prepare the handshake**: delete `run/`, generate a token (256 bits) and
   a launch nonce.
3. **Set up stdio** [decision]: Android app processes start with fd 1/2 on
   `/dev/null`. Create pipes, start the reader threads, then `dup2` the pipes
   onto fd 1/2. Readers never write to fd 1/2. In ordinary builds the readers
   drain and discard; only a debug build flag forwards the lines (tagged
   `node-stdio`) to the `log` crate. Whether NSH itself writes to
   stdout/stderr is [unverified]; M0 checks that NSH logs still appear.
4. **No `setenv`, no `chdir`** [decision]. Both are process-wide and unsafe in
   a multi-threaded process; everything Node needs goes through argv and the
   bootstrap script (section 4.4). All paths are absolute.
5. **Start Node** on a dedicated thread with an 8 MiB stack (V8's own
   `--stack-size` is left at its default). `libnode.so` exports
   `node::Start(int, char**)` as `_ZN4node5StartEiPPc`; load it with
   `dlopen("libnode.so")` (for example the `libloading` crate). argv is one
   leaked contiguous buffer (libuv requires contiguous strings) followed by a
   pointer array with `argv[argc] == NULL`. [verified: symbol in the arm64
   binary; the plain `main()` embedder of section 15.2 starts the armeabi-v7a
   binary on the reference device; contiguous argv in the fork's
   `mobile-src/tools/mobile-test/android/testnode/app/src/main/cpp/native-lib.cpp`]

   ```
   node --max-old-space-size=256 <bundle>/main.mjs
        --token=<token> --nonce=<nonce> --run-dir=<run> --tmp-dir=<cache>/node-tmp
        --home=<noBackup> --compile-cache=<cache>/node-compile-cache [--ca=<pem>]
   ```

   Try calling the C++ function through a C-ABI function pointer first
   (`(int, char**) -> int` has the same calling convention on aarch64)
   [unverified]; if it misbehaves, add the three-line C++ shim the fork's
   `native-lib.cpp` uses, built with NDK r27d.
6. **Wait for the handshake file** `run/ready.json`, written by Node with
   temp + rename after `listen()` succeeds: `{nonce, pid, port}` or
   `{nonce, pid, error:{code, message}}`. Accept it only if the nonce matches.
   Resolve `{port, token}` to TSX, or the error.
7. **If `node::Start` returns** (the event loop drained, which normal
   operation prevents because the listener is open): log the exit code and
   enter `Fatal`. Do not panic. `process.exit()` and Node's default handling
   of an uncaught exception or unhandled rejection never return here: they
   leave through libc `exit()` and end the app process. [verified: fork
   `native-lib.cpp` comment on `process.exit()`]

### 4.3 Android library `node-host.aar`

An `.aar` is a zip. NSH packages an `.aar` listed by an nshm without Gradle:
its `jni/<abi>/*.so` go into the APK for the ABIs the package has, and its
`assets/` join the app's assets. NSH stops the build when an `.aar` requires
an API level above 26, has an `Application` class, uses manifest merge rules,
ships `res/` without `R.txt`, or leaves out an ABI the package has.
[verified: nsh.dev `docs/packaging` "Java code", `docs/nshm` "What the
packaged app needs"]

```
node-host.aar
├── AndroidManifest.xml          package com.almanack.nodehost, minSdkVersion 24
├── classes.jar                  empty; if NSH rejects it, one trivial class
├── jni/armeabi-v7a/libnode.so          nodejs-mobile (section 8)
├── jni/armeabi-v7a/libc++_shared.so    from NDK r27d 27.3.13750724
│   (jni/arm64-v8a/ with the same two files once arm64 is added)
└── assets/
    ├── nodejs-project.tar       the bundle (layout below)
    └── nodejs-project.sha256    its SHA-256 (the extraction stamp)
```

- `minSdkVersion 24` matches the API level the fork builds `libnode.so` for,
  and satisfies NSH's ≤ 26 rule. [decision]
- `libc++_shared.so` comes from a local NDK r27d,
  `toolchains/llvm/prebuilt/<host>/sysroot/usr/lib/aarch64-linux-android/`,
  with its SHA-256 recorded by the script. Exactly one copy may end up in the
  APK. If NSH ships its own, it must be from NDK r27 or come with evidence of
  ABI compatibility; otherwise stop and escalate. [decision]
- Packaged with `--abi armeabi-v7a` for the PoC.

Listed from the nshm's `Cargo.toml`:

```toml
[package.metadata.nsh.android]
libraries = ["android/node-host.aar"]
```

Built by `scripts/build-aar.sh`, not Gradle. Large binaries are never
committed (section 10).

**Bundle layout** (`nodejs-project.tar`, root = contents of `node-project/`)
[decision]:

```
main.mjs              bootstrap (section 4.4)
src/app.mjs           the application
package.json
package-lock.json     npm integrity for unkernel and ws
node_modules/         from `npm ci`; unkernel.wasm is taken from here
distro/alpine.erofs   pinned image (section 8)
```

Extracted to `<noBackupFilesDir>/node/bundle-<sha256>/`; the entry is
`<that dir>/main.mjs`.

### 4.4 Node bundle

**`main.mjs` (bootstrap)** runs first and imports nothing else statically:

1. Parse argv.
2. Set `process.env.TMPDIR` and `process.env.HOME` (Android has no `/tmp`, and
   Node's `os.tmpdir()` returns `/tmp` when `TMPDIR`/`TMP`/`TEMP` are unset;
   `os.tmpdir()` and `os.homedir()` follow `process.env` at call time).
   [verified: Node 24.20.0 on desktop; fork `docs/EMBEDDING.md`] These writes
   happen on the Node thread; the residual multi-threading risk is accepted.
3. `module.enableCompileCache(<dir>)` and, if `--ca` is given,
   `tls.setDefaultCACertificates()` (Node trusts only its bundled Mozilla
   roots, not the device store). [verified: both exist in Node 24.20.0; fork
   `docs/FAQ.md`]
4. Install `uncaughtException` and `unhandledRejection` handlers that only
   report and enter the fatal state (section 6.3). They do not try to recover.
5. Start the WebSocket server on `127.0.0.1:0` (the `ws` package; Node 24 has
   a WebSocket client but no server). The open listener keeps the event loop
   alive from here on.
6. `await import("./src/app.mjs")`. If the import fails, write the handshake
   file with `{error}` instead of the port.
7. Write `run/ready.json` (temp + rename) with the nonce.

**`src/app.mjs`**:

- Calls `checkSupport()` (unkernel) and reports the result.
- `createKernel()` with:
  - `distro`: absolute path of `distro/alpine.erofs`. The root is an overlay
    with an in-memory upper layer; no disk options are needed. [verified on
    desktop]
  - `memoryMiB`: try 384, then 256, 192, 128 (the Node default of 2048 is
    too much for a phone). On the 32-bit reference device the app process
    cannot allocate 384 MiB of wasm memory, although a plain executable can;
    256 works (`docs/milestones/m0-m1.md`). The host never gets guest memory back until the kernel stops
    (no balloon). [verified: unkernel README]
  - no `net` in M0 to M2: networking is off. [verified on desktop] From M3:
    `net: wispBackend("wss://<server>/wisp/", { headers: { Authorization:
    "Bearer <device token>" } })`. Never `directBackend()` in production
    (section 9).
  - inline mode (the default), one CPU. `worker: true` and `cpus > 1` depend
    on `worker_threads` under nodejs-mobile [unverified; later].
- One pty per terminal session: `vm.spawn()` gives a login shell with
  `write`, `resize(cols, rows)` (the guest gets SIGWINCH), `output` and
  `ended`. The guest program waits while nobody reads its output, which gives
  natural backpressure. [verified: unkernel README "Run programs"]
- On any VM exit (`exited.kind` = `halt`, `panic`, `trap`, `fatal`, or
  `stopped`; `js/core/kernel.ts` `ExitKind`) while Node is healthy: end all
  ptys, fail pending operations with `vm_exited`, report `exited`, and boot a
  fresh guest when the UI sends `reboot`. A second `createKernel()` in the
  same Node process works. [verified on desktop after `halt`; Android and
  abnormal exits unverified]
- Never call `process.exit()`.

### 4.5 Server side (not in this repo)

Listed because the trust model depends on it (section 9). Its concrete design
is an owner item (section 13.2).

- **Wisp proxy** (for example `@mercuryworkshop/wisp-js` or epoxy-server) that
  authenticates the device by the `Authorization` header at the WebSocket
  upgrade and allows connections to the bastion only. unkernel's client
  speaks **Wisp v1 only**, so Wisp v2's built-in authentication is not
  available; on Node the client can send handshake headers.
  [verified: unkernel `js/core/net-wisp.ts`]
- **Recording bastion** (SSH/Kubernetes proxy with session recording) that
  terminates the operator's connections. Wisp only sees encrypted bytes, so
  command-level recording happens here.
- **Target hosts** accept only bastion-originated sessions with short-lived,
  CA-signed credentials, and reject direct access.
- **Step orchestration**: steps, approvals, and short-lived credentials bound
  to a step and its targets.
- **Append-only, tamper-evident log storage**.

## 5. Startup sequence

```
TSX mount
  └─ NodeHost.start()                                     (Rust, section 4.2)
       ├─ resolve dirs via JNI
       ├─ extract nodejs-project.tar → bundle-<sha256>/ (if missing)
       ├─ delete run/, generate token + nonce
       ├─ stdio pipes + readers, then dup2
       ├─ thread "node" (8 MiB): node::Start(argv, NULL-terminated)
       │     main.mjs: env, compile cache, CA, error handlers,
       │               listen 127.0.0.1:0, import src/app.mjs, write run/ready.json
       │     src/app.mjs: checkSupport(), createKernel() → boot (state "booting" → "ready")
       └─ wait for run/ready.json with matching nonce (60 s) → {port, token}
TSX: websocket.connect("ws://127.0.0.1:<port>/", { headers: { Authorization: "Bearer <token>" } })
Node → TSX: hello {v:1, vm:{state}, sessions:[…]}
TSX (after the terminal's first onResize): open {rid, cols, rows} → opened {rid, id}
```

## 6. Local protocol (TSX ↔ Node), version 1

### 6.1 Transport and connection rules

- M0 to M2: TCP on `127.0.0.1`, ephemeral port, `Authorization: Bearer
  <token>` checked at the HTTP upgrade; a missing or wrong token gets 401 and
  no WebSocket. [decision]
- At most **one authenticated client**; a new authenticated client replaces
  the old one (the old one is closed).
- At most **4 pending handshakes**. The limit and a **5 s** deadline start
  when the TCP connection is accepted, before any HTTP bytes arrive. Over the
  limit the socket is closed at once; HTTP 503 is sent only when a complete
  request has been read and the limit is then exceeded.
- The token is never logged.
- **Before any build that carries real credentials (M3 onward), the TCP
  channel is replaced by a Unix socket between Rust and Node, with the nshm
  exposing the stream to TSX**, so nothing listens on a port that other apps
  on the device can reach. [decision]

### 6.2 Messages

Text frames, JSON objects with a type field `t`. Each frame is at most
**64 KiB after JSON encoding**, in both directions; TSX splits pastes.

| Direction | Message | Meaning |
|---|---|---|
| Node → TSX | `{t:"hello", v:1, vm:{state, exit?, error?}, sessions:[{id, cols, rows, off}]}` | First message after authentication. `state`: `booting`, `ready`, `exited` (with `exit:{kind, code, reason}`), `failed` (`createKernel()` rejected; `error:{code, message}`), `fatal` (section 6.3) |
| TSX → Node | `{t:"open", rid, cols, rows}` | New pty. Sent after the terminal's first `onResize` |
| Node → TSX | `{t:"opened", rid, id}` | Session created; Node allocates `id` |
| TSX → Node | `{t:"attach", rid, id, from}` | Reattach to a retained session from byte offset `from` |
| Node → TSX | `{t:"gap", id, from, to}` | Output in `[from, to)` was evicted from the ring |
| Node → TSX | `{t:"attached", rid, id, off}` | Replay finished; live output follows |
| TSX → Node | `{t:"in", id, d}` | Terminal input (`onData`) |
| TSX → Node | `{t:"resize", id, cols, rows}` | Terminal size (`onResize`) |
| TSX → Node | `{t:"close", id}` | Hang up the session |
| Node → TSX | `{t:"out", id, off, d}` | Output text; `off` = offset of its first byte |
| Node → TSX | `{t:"end", id, code?, signal?}` | Session ended (after the last `out`) |
| Node → TSX | `{t:"boot", stage}` | Kernel boot progress (`onProgress`) |
| Node → TSX | `{t:"kernel", line, important}` | Kernel log lines (unkernel `ConsoleRouter`) |
| Node → TSX | `{t:"exited", kind, code, reason}` | VM ended (section 4.4) |
| TSX → Node | `{t:"reboot", rid}` | Boot a fresh guest after `exited` or `failed` |
| TSX → Node | `{t:"step", …}` | UI step events for the audit stream; rejected with `unsupported` until M4 |
| Node → TSX | `{t:"error", rid?, id?, code, message}` | Request failed |
| Node → TSX | `{t:"fatal", code, message}` | Node entered the fatal state; followed by close 4001 |

Rules:

- `rid` is a strictly increasing integer per connection. Any `rid` not
  greater than the highest seen gets `error bad_rid` and creates nothing.
- TSX sends `in`/`resize` only after `opened`; unknown `id` → `error`.
- `cols` and `rows` must be 1..1000, otherwise `error`.
- A `hello` version mismatch closes the socket with code 4000.
- At most 8 sessions.

### 6.3 Output, backpressure and lifecycle

- **Text**: UTF-8 with replacement (`TextDecoder`, `fatal: false`,
  `stream: true`), one decoder per session; Node flushes the decoder and sends
  the trailing output before `end`.
- **Offsets** count UTF-8 bytes of the decoded text Node sends, not raw pty
  bytes.
- **Backpressure**: one connection-wide send queue covers replay and live
  output, with capacity checked before each frame is enqueued. Above 1 MiB
  buffered, Node stops reading every pty's output and replay; it resumes all
  below 256 KiB, serving sources round-robin. The guest then waits, so
  nothing is truncated. Queued input per session is capped at 1 MiB; beyond
  it, `error input_overflow` and the frame is dropped. NSH's `websocket`
  module also stops network reads while 8 messages or 8 MiB are unread.
  [verified: nsh.dev standard modules]
- **Retention**: ptys belong to Node and survive a socket drop for a 5-minute
  grace period. Each session keeps a 256 KiB ring of sent text, cut and
  evicted only at character boundaries. `attach` replays from
  `max(from, ring start)` (a `from` inside a character rounds up to the next
  boundary), sending `gap` first if output was lost and `attached` last.
  After the grace period the pty is hung up.
- **Fatal state** (uncaught exception or unhandled rejection in Node): the
  current client gets `fatal` and close 4001; afterwards the listener answers
  every new connection with `hello` (`vm.state: "fatal"`) and closes it, and
  rejects `open`, `attach` and `reboot`. It stays up for these status checks
  for the life of the process. The UI shows "restart the app".
- **Responsiveness**: in inline mode a busy guest and the bridge take turns on
  one thread. M2 requires input echo within 200 ms while `yes > /dev/null`
  runs. Worker mode is a later option.

### 6.4 Logging policy

Ordinary builds log structured lifecycle events only. Never log message
payloads, terminal input or output, tokens or credentials. Uncaught errors
are reported as `{code, message}`, the message truncated to 200 characters,
no stack. Stacks and raw stdio forwarding (section 4.2 step 3) require the
debug build flag. Until a lint rule exists, this is a review checklist item.

## 7. nodejs-mobile embedding rules

### 7.1 Facts about the runtime

From digidem's `nodejs-mobile-android-24.20.0-0.zip`, built from commit
`9011fa4364d33b6f5e05d1408051b7e08ffb8dae`, which the Almanack fork's
`v24.20.0-0` tag also points to (checked 2026-12-12) [verified]:

| Item | Value |
|---|---|
| Node / V8 | 24.20.0 / 13.6 |
| ABIs | `arm64-v8a`, `armeabi-v7a`, `x86_64` |
| `libnode.so` size, uncompressed | `armeabi-v7a` 79,439,076 bytes; `arm64-v8a` 87,472,464 bytes |
| ELF LOAD alignment | `0x4000` in both (16 KB pages) |
| Needed libraries | `libm.so`, `libdl.so`, `liblog.so`, `libc++_shared.so`, `libc.so` |
| Entry point | `node::Start(int, char**)` exported (`_ZN4node5StartEiPPc`) |
| Built with | NDK r27d `27.3.13750724`, on Linux only (fork `docs/BUILDING.md`) |
| V8 trap handler | Disabled on Android (`V8_TRAP_HANDLER_SUPPORTED false`, fork `docs/PATCHES.md`): wasm memory accesses use explicit bounds checks, slower but with the same behavior |

### 7.2 How each embedding need is met

The fork's `docs/EMBEDDING.md` describes environment variables to set before
`node::Start`. This project sets none of them from Rust (section 4.2):

| Need | How [decision] |
|---|---|
| Heap cap | `--max-old-space-size=256` in argv (an absolute old-generation limit; the `-percentage` form scales from total device RAM, since Android has no per-app limit for it to read). M0 records `process.execArgv` and `v8.getHeapStatistics().heap_size_limit` against a baseline run without the flag on the same device |
| `TMPDIR`, `HOME` | `process.env` in the bootstrap (section 4.4) |
| Private CA | `tls.setDefaultCACertificates()` in the bootstrap |
| Compile cache | `module.enableCompileCache()` in the bootstrap |
| Working directory | Not changed; all paths absolute |
| `UV_THREADPOOL_SIZE` | Left at the default (read on first use, so the bootstrap could still set it) |

Note: the fork's guide says exceeding "the cgroup limit" kills the app; on
Android, memory pressure is handled by the low-memory killer, and whether a
per-app memory cgroup limit applies is [unverified].

### 7.3 Behavior to design around

- One Node instance per process, never restartable (section 4.2).
- `process.exit()`, an uncaught exception or an unhandled rejection ends the
  app process (section 4.2 step 7); the bootstrap's handlers turn the last
  two into the fatal state instead (section 6.3).
- `child_process` is not usable. unkernel does not need it.
- Flavor [decision]: **`full`**. `lite` drops ICU, the inspector and
  `node:sqlite`, and on Android enables V8 pointer compression (a 4 GB heap
  cage per isolate, about 40% less JS heap). Evaluate `lite` after M1 if
  memory is the problem; check that WebAssembly and JSPI still work.

## 8. Dependencies and pins

| Dependency | Pin | Source |
|---|---|---|
| nodejs-mobile, PoC | digidem's `nodejs-mobile-android-24.20.0-0.zip` (`full`), SHA-256 `f5ffbaf4f2679fa9180b0758c637c2f8fc8828300f95129badf213a028fb37bb`; `bin/armeabi-v7a/libnode.so` SHA-256 `3567b0fd96dc4dff1e68226bb866b6307e427a0ea8eddca74f49eefec8043265`; `bin/arm64-v8a/libnode.so` SHA-256 `c323bf14426e3b47f252cd78b167f293cf32748c440a2d573ad84de5c5e35a84` | https://github.com/digidem/nodejs-mobile/releases/tag/v24.20.0-0. **Owner-approved for the PoC** (2026-12-12): built from the commit the Almanack fork's `v24.20.0-0` tag points to. The fork has published no release; its own pipeline (Actions → "Cut release", BrowserStack gate, fork `docs/RELEASING.md`) is out of PoC scope |
| unkernel | npm `unkernel@0.3.0-261208-e33fa0c` (`dist/unkernel.wasm`, 13,323,399 bytes; zero runtime dependencies), locked in `node-project/package-lock.json` | npm |
| Alpine image | `https://github.com/pithings/unkernel/releases/download/v0.3.0-261208-e33fa0c/alpine.erofs`, 4,046,848 bytes, SHA-256 `dc82c43f120ba8e0ff9444dc80da489519c8e97fcd9c979b99630e12f297046a`, image `alpine-3.24.4-aec4c39d8fbadfdc`. Bundled in the APK, never downloaded at run time | the release's `distros.json` [verified] |
| `ws` | 8.23.2, locked in `package-lock.json` | npm |
| NSH CLI | **0.9.0** (tag `v0.9.0`, commit `24aaed6cad66d4456cbaae5145694dd9c1aafae0`), installed with `curl -fsSL https://nsh.dev/install.sh \| NSH_VERSION=v0.9.0 sh` (the script checks the archive's SHA-256). Not Homebrew and not `nsh update`, which follow the latest release. The running CLI selects the native runtime, so the CLI version is the pin | nsh.dev `docs/installation` [verified] |
| Rust | 1.99.1 (`rust-toolchain.toml`), target `aarch64-linux-android` | rustup |
| JDK | 17 | |
| Android SDK | `platforms;android-35`, build-tools 35.0.1 | sdkmanager |
| Android NDK | r27d `27.3.13750724` (matches the fork) | sdkmanager |

`scripts/check-env.sh` verifies these versions before any build.

## 9. Network, logging and trust model

**The device is not trusted.** The operator controls the phone; a rooted
device can modify the app, Node and the guest. Therefore:

1. **Authoritative logs are produced server-side**: step orchestration
   (start, end, approvals, credential issuance), the recording bastion
   (commands, session recordings), and the target hosts (auditd/eBPF).
2. **All guest network traffic goes through Almanack's Wisp proxy**
   (`wispBackend`, Wisp v1), whose allow-list is enforced on the server. The
   app never uses `directBackend()` in production builds. The device
   authenticates with an `Authorization` header at the Wisp upgrade.
3. **Credentials are short-lived and step-bound**, issued per step by the
   server, and never stored long-term on the device. They can be delivered
   into the guest through unkernel host commands or an in-memory mount
   (`MemoryFs`), not written to the guest disk. [decision; details deferred
   to M3/M4]
4. **The client audit stream (M4) is advisory, but complete and ordered.**
   Node is the single shipper. It merges UI step events, session
   input/output, `exec` results, important kernel lines and VM exit events
   into one stream. Each record has `step_id`, a monotonic `seq` and the hash
   of the previous record, so the server can detect gaps and edits and
   cross-check the stream against the bastion's recordings. It is buffered on
   disk (`no_backup`) while offline. This stream is the only place terminal
   data is recorded; it never goes to the device log (section 6.4).
5. Process-level auditing inside the guest is best effort. The unkernel
   kernel config has no `CONFIG_AUDIT`, no `BPF_SYSCALL` and no kprobes;
   `CONFIG_FANOTIFY` is on, so a guest daemon can watch `FAN_OPEN_EXEC`.
   [verified: unkernel `kernel/patches/linux/wasm-add-kw_defconfig.patch`]
   Process-level auditing that counts is done on the target hosts.

## 10. Repository layout (proposed)

```
al-mobile-runtime/
├── AGENTS.md                  rules for agents working here
├── README.md
├── docs/architecture.md       this document
├── app/                       the NSH app; `nsh package` runs here
│   ├── App.tsx
│   ├── src/
│   ├── nsh.json, nsh.lock
│   └── ext/node-host/         Rust nshm
│       ├── Cargo.toml         [package.metadata.nsh.android] libraries
│       ├── src/lib.rs
│       └── android/node-host.aar      generated, gitignored
├── node-project/              the Node bundle (section 4.3 layout)
│   ├── main.mjs
│   ├── src/app.mjs
│   ├── package.json, package-lock.json
├── rust-toolchain.toml
├── scripts/
│   ├── check-env.sh           verify the pinned toolchain (section 8)
│   ├── fetch-libnode.sh       download the pinned nodejs-mobile zip, verify SHA-256
│   ├── fetch-distro.sh        download the pinned Alpine image, verify SHA-256
│   ├── build-aar.sh           npm ci, tar + sha256, assemble node-host.aar (no Gradle)
│   └── package-android.sh     wraps `nsh package App.tsx --target android --abi armeabi-v7a`
└── vendor/                    downloaded artifacts, gitignored
```

Never commit `libnode.so`, `libc++_shared.so`, `unkernel.wasm`, distro images
or the `.aar`; the scripts fetch them by pinned hash. The fork and the unkernel
release are public, so the scripts need no credentials.

Build host: `nsh package` with a Rust nshm needs Rust, the Android SDK, a JDK
and the NDK. [verified: nsh.dev `docs/packaging`] Without `--keystore`,
`nsh package` signs with the debug key (`~/.android/debug.keystore`, created
if missing), and `--run` installs and launches on the connected device.
[verified: nsh.dev `docs/packaging`] Building `libnode.so` itself needs
Linux; consuming a released zip does not.

## 11. iOS (out of scope, recorded for later)

iOS forbids JIT for third-party apps, so nodejs-mobile runs V8 jitless on iOS.
There it has no native WebAssembly and installs the pure-JS polywasm polyfill
[verified: fork `docs/FAQ.md`, `docs/CHANGELOG.md`]. polywasm has no JSPI and
would be far too slow for unkernel. An iOS version would need a different host
(WKWebView with JSPI, iOS 27+ per the unkernel README) and is a separate
design.

## 12. Milestones

Each milestone ends with a short record in `docs/` of what was verified, on
which device and Android version. M0 to M2 are hermetic (section 3).
Milestone APKs stay internal (section 13.2, licenses); each carries a record
of the pinned artifacts and their hashes.

**M1 is the go/no-go gate.** If unkernel cannot be made to boot and run the
pinned Alpine on the embedded Node on the reference device (O2), the project
is abandoned; there is no fallback host. (Owner decision, 2026-12-12.) The
M1 record must then state what failed and on which device, so the decision
can be revisited if nodejs-mobile, NSH or unkernel change.

| # | Goal | Done when |
|---|---|---|
| M0 | Node starts inside an NSH-packaged APK | Logs show `process.versions` (node 24.20.0) and `checkSupport().ok === true` from a packaged APK on the reference device; `os.tmpdir()` is the cache path and a temp file can be written there; the heap check of section 7.2 passes. APK inspection: the `.aar` assets are present; every `.so` (including `libnsh.so`) is for the packaged ABI (`llvm-readelf -h`); exactly one `libc++_shared.so` (section 4.3). 16 KB page compatibility matters only for arm64 on Android 15+ and is out of PoC scope. NSH's own logs still appear |
| M1 | unkernel boots the pinned Alpine | `uname -a` exits 0 with `aarch64` in its output; `/etc/alpine-release` is `3.24.4`; `mount` shows `/` as overlay with `/kw/distro` in its lower dirs. A clean `poweroff` and an abnormal guest exit both lead to a successful `reboot` (how to induce a guest panic is chosen in M1). Measurements, recorded separately: extraction time, wasm compile, guest boot to `ready`, `uname` round trip, peak RSS during extraction and boot, idle RSS, and RSS after a workload touching ~256 MiB of guest memory. Pass thresholds: owner item |
| M2 | Terminal end to end. **PoC scope** (agreed 2026-12-12, done, `docs/milestones/m2.md`): one session; input, output, resize; Ctrl-C, Tab, arrows through a key bar; Chinese input; `vi` and `top`; echo while the guest is busy; background/foreground. The rest of this row moves to M5 | `<Terminal>` drives a login shell through protocol v1: auth rejection (401), the 4-handshake cap, one-client replacement; multibyte characters split across frames, paste, Ctrl-C, arrows, Tab; resize proven by `stty size` before and after rotation and by `sh -c 'trap "echo WINCH" WINCH; while :; do sleep 1; done'` printing `WINCH`; IME: a Chinese pinyin composition committed and cancelled, and the keyboard appearing/disappearing; input echo within 200 ms while `yes > /dev/null` runs; reattach after a socket drop with `gap`/`attached`; `ws://127.0.0.1` works under the default cleartext policy (else section 4.1 fallback) |
| M3 | Network | TCP channel replaced by the Unix socket (section 6.1); guest `wget`/`ssh` reach a test server through a Wisp proxy with device authentication |
| M4 | Audit | Client audit stream with `seq` and hash chain reaches a test endpoint; offline buffering works; `step` events are accepted |
| M5 | Hardening | Foreground service (an nshm `android.application` `<service>` plus permissions) so Android does not freeze Node in the background; memory caps tuned; persistent data disk |

## 13. Open questions and risks

### 13.1 Technical risks (resolved by milestones)

| # | Question | Status | Plan |
|---|---|---|---|
| R1 | Does unkernel (wasm + JSPI) run on nodejs-mobile v24.20 on Android? | **Verified inside the NSH app** on the reference device (`docs/milestones/m0-m1.md`) | M0/M1. Failure at M1 ends the project (section 12) |
| R2 | Does `nsh package` accept the hand-made `.aar` (empty `classes.jar`, `jni/`, `assets/`)? | verified: yes | M0; fallback: one trivial class |
| R3 | `libc++_shared.so` conflict with a copy shipped by NSH | verified: NSH ships none; one copy in the APK | M0 APK inspection |
| R4 | Calling `node::Start` through a C-ABI pointer from Rust | verified: works on armeabi-v7a | M0; C++ shim if needed |
| R5 | APK size: `libnode.so` 87 MB uncompressed plus unkernel 13 MB plus image | known | Measure at M1; consider an App Bundle (`--format aab`), `lite` |
| R6 | Memory: V8 heap + guest memory (no balloon) under the low-memory killer | unverified | M1 measurements; heap flag; smaller `memoryMiB` |
| R7 | Background execution: Android freezing or killing Node | known | M5 foreground service |
| R8 | NSH native WebSocket and Android's cleartext policy | works on Android 8.1, where the policy does not apply; unverified on Android 9+ | M2; Unix socket fallback |
| R9 | Does NSH write to stdout/stderr (affected by our `dup2`)? | verified: NSH logs to logcat (tag `nsh`) and still appears | M0 |
| R10 | `worker_threads` / SMP under nodejs-mobile | unverified | After M1, optional |
| R11 | Is `/proc/sysrq-trigger` available in unkernel to induce a guest panic? | verified: `echo c > /proc/sysrq-trigger` → `exited {kind:"panic"}` | — |
| R13 | 32-bit app processes cannot allocate a 384 MiB wasm memory (address space) | verified on the reference device | Guest memory steps down to 256 MiB; record the limit per device |
| R12 | CPU-bound guest work on the reference device is slow: `seq 100000 \| sort -r` took 66 s (section 15.2). The JIT tier is active on 32-bit V8 (85 blocks compiled, none failed); the device is roughly 30 times slower than the macOS arm64 host | measured inside the APK (`docs/milestones/m0-m1.md`) | Record; not a gate unless O3 says so |

### 13.2 Owner items

| # | Item | Blocks |
|---|---|---|
| O2 | **Test devices.** Resolved 2026-12-12: the reference device is a **Lenovo StarView** (`lineage_starfire`, LineageOS 15.1 unofficial, Android 8.1 / API 27, Snapdragon `msm8953` with a 32-bit kernel 3.18 `armv7l`, ABI `armeabi-v7a` only, 8 cores, 1.9 GB RAM), reached by network adb over Tailscale at `lenovo-starview.taila80d32.ts.net:5555` | — |
| O3 | **M1 thresholds**: pass numbers for boot time and RSS, or M1 as measurement-only | M1 |
| O4 | **Server side**: who designs and runs the Wisp proxy (device auth), the recording bastion and the target-side control that rejects direct access | M3 |
| O5 | **Licenses**: notices and source-offer obligations for the GPL-2.0 kernel and busybox (unkernel base) and the Alpine packages in the APK | Any external distribution |

## 14. References

- unkernel: https://github.com/pithings/unkernel (README; `js/core/support.ts`,
  `js/core/net-wisp.ts`, `js/core/kernel.ts`, `js/core/block.ts`,
  `kernel/patches/linux/wasm-add-kw_defconfig.patch`); npm `unkernel`.
- nodejs-mobile (Almanack fork): https://github.com/Almanack-LLC/nodejs-mobile,
  branch `recipe` (`README.md`, `docs/BUILDING.md`, `docs/EMBEDDING.md`,
  `docs/FAQ.md`, `docs/PATCHES.md`, `docs/RELEASING.md`,
  `.github/workflows/build.yml`, `.github/workflows/cut-release.yml`,
  `mobile-src/tools/mobile-test/android/testnode/app/src/main/cpp/native-lib.cpp`).
  Upstream of the fork: https://github.com/digidem/nodejs-mobile.
- NSH docs (`.md` versions are served at the page URL plus `.md`):
  https://nsh.dev/docs/installation, https://nsh.dev/docs/nshm,
  https://nsh.dev/docs/packaging, https://nsh.dev/docs/android,
  https://nsh.dev/docs/sandbox-and-capabilities,
  https://nsh.dev/elements/terminal, https://nsh.dev/modules/standard-modules,
  https://nsh.dev/modules/globals.
- Wisp protocol: https://github.com/MercuryWorkshop/wisp-protocol; server:
  https://github.com/MercuryWorkshop/wisp-js.
- Hermes without WebAssembly (third-party verification of the Hermes build in
  React Native 0.86.3, 2026-10): https://github.com/noka-lang/noka-vm/issues/2.

## 15. Evidence record

### 15.1 Desktop

**2026-12-12, macOS arm64 host (not Android)**, upstream Node v24.20.0
(V8 13.6.233.17, the same Node and V8 versions as the pinned nodejs-mobile),
`unkernel@0.3.0-261208-e33fa0c`:

- `typeof WebAssembly.Suspending` and `typeof WebAssembly.promising` are
  `"function"` without flags.
- `checkSupport()` →
  `{"ok":true,"wasm":true,"bigint":true,"jspi":true,"memory64":true,"problems":[]}`.
- `createKernel({ memoryMiB: 256 })` (no distro, no `net`): `uname -a` →
  `Linux unkernel 7.3.8+ #3c60c9d1b216 Tue Dec  8 00:03:03 UTC 2026 aarch64 Linux`,
  exit 0, about 160 ms from `createKernel` to the result. After `poweroff`
  (`exited` = `{code:0, reason:"halt", kind:"halt"}`), a second
  `createKernel()` in the same process boots again.
- With the pinned Alpine image and `memoryMiB: 512`: `/etc/alpine-release` =
  `3.24.4`; writing `/root/x` works; `/` is
  `overlay (lowerdir=/kw/layer:/kw/distro, upperdir=/kw/tmp/upper, …)`;
  about 190 ms to the first result.
- `--max-old-space-size-percentage=10` is accepted on the command line and in
  `NODE_OPTIONS`, and gave a 1420 MiB heap limit on a 12 GiB host (a
  percentage of total RAM); `--max-old-space-size=256` gave 448 MiB
  `heap_size_limit` (the limit includes more than the old generation).
- `tls.setDefaultCACertificates` and `module.enableCompileCache` exist;
  assigning `process.env.TMPDIR` / `HOME` changes `os.tmpdir()` /
  `os.homedir()`.

### 15.2 Reference device, outside NSH

**2026-12-12, Lenovo StarView (Android 8.1, `armeabi-v7a`, 1.9 GB RAM)**, over
network adb. Not yet inside an NSH APK: a 5-line embedder (the fork's
`mobile-src/tools/mobile-test/smoke/node_embedder.cpp`: `main()` calls
`node::Start`) built with NDK 27.1 for `armv7a-linux-androideabi24`, linked
against digidem's `armeabi-v7a/libnode.so` and the NDK's `libc++_shared.so`,
run from `/data/local/tmp` with `LD_LIBRARY_PATH`, `HOME` and `TMPDIR` set and
`--max-old-space-size=192`.

- Linking the embedder with the static libc++ (`-static-libstdc++`) made Node
  abort with `std::bad_cast`: the embedder and `libnode.so` must share one
  `libc++_shared.so`. (Not an issue for the Rust nshm, which does not link
  libc++.)
- `process.versions`: node 24.20.0, v8 13.6.233.17-node.53, mobile
  24.20.0-0, `process.arch` `arm`.
- `WebAssembly.Suspending` and `.promising` exist; unkernel `checkSupport()` →
  `{"ok":true,"wasm":true,"bigint":true,"jspi":true,"memory64":true,"problems":[]}`.
  The bundled `unkernel.wasm` uses 32-bit memory (no `memory64` in its
  `target_features`; the kernel README calls it "the 32-bit-memory build every
  host runs").
- No distro, `memoryMiB: 256`: `uname -a` →
  `Linux unkernel 7.3.8+ … aarch64 Linux`, exit 0, 2484 ms from
  `createKernel` to the result; `poweroff` → `exited {kind:"halt"}`.
- Pinned Alpine, `memoryMiB: 384`, as root:

  | Command | Result | Time | Process RSS after |
  |---|---|---|---|
  | `createKernel` to ready | | 456 ms | |
  | `cat /etc/alpine-release; uname -m; mount \| grep ' / '` | `3.24.4`, `aarch64`, overlay with `lowerdir=/kw/layer:/kw/distro` | 3269 ms | 105 MiB |
  | `echo hi > /root/x && cat /root/x` | `hi` | 77 ms | 106 MiB |
  | `seq 100000 \| sort -r \| head -1` | `99999` | 66409 ms | 117 MiB |
  | `apk --version` | `apk-tools 3.0.9-r0, compiled for aarch64.` | 989 ms | 126 MiB |
  | `dd` 64 MiB into `/tmp` | 256 MB/s inside the guest | 405 ms | 187 MiB |

  Peak RSS (`VmHWM`) 187 MiB; clean `poweroff`.

This answers R1 for this device outside the APK: the M1 criteria pass when
Node is started from a plain executable. M0/M1 still have to show the same
inside the NSH-packaged app.

