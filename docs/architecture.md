# al-mobile-runtime: architecture

Status: PoC (M0 to M2) built and checked on the reference device, 2026-12-13
(`docs/milestones/`). The design was reviewed by two agents (agy, Codex) with
consensus on everything except the owner items in section 13.2.

**What lives where.** This document keeps the purpose, the architecture,
the design choices and their rationale, the pinned versions (section 8), the
milestones (section 12) and the risk table (section 13). The behavior as
built is specified in OpenSpec, under [`openspec/specs/`](../openspec/specs/):

| Capability | Spec |
|---|---|
| Node startup and lifecycle (`NodeHost`, bootstrap) | [`node-host`](../openspec/specs/node-host/spec.md) |
| Local bridge, protocol v1 (PoC subset) | [`local-bridge`](../openspec/specs/local-bridge/spec.md) |
| Guest boot, exit, reboot, diagnostics | [`guest-lifecycle`](../openspec/specs/guest-lifecycle/spec.md) |
| Terminal UI and interaction | [`terminal`](../openspec/specs/terminal/spec.md) |

A rule is written in one place only: when a spec states it, this document
links to the spec. Designed but unbuilt behavior stays here, marked as
planned with its milestone, until an OpenSpec change builds it. Every claim
is marked as one of:

- **[verified]**: checked against source, documentation, a binary or a test
  run, with the reference given; device checks name the device and Android
  version. Section 15 and `docs/milestones/` record the tests run.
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
available; nodejs-mobile and NSH ship both. iOS is planned through the Node-free native host of milestone N1 (section 11); the Android app keeps the Node host through N1 and until a later migration change.
API 26 is NSH's packaging floor, not yet a product commitment; the supported
device range is an owner decision (section 13.2).

## 2. Background: why these pieces

| Need | Choice | Why |
|---|---|---|
| A real Linux with real `fork`, MMU, ext4, TCP/IP, and the distributions' own arm64 packages | unkernel | The kernel is compiled to wasm (fast syscalls, real page tables); user programs are unmodified aarch64 binaries, so Alpine `apk` and Debian `apt` packages run as they are. [verified: unkernel README] |
| A JS engine with WebAssembly and JSPI on Android | Node.js 24 via nodejs-mobile (Almanack fork) | unkernel requires `node >= 24` (`package.json` `engines`) and checks JSPI with a real suspend/resume round trip (`js/core/support.ts`). On Android, V8 keeps its JIT and native WebAssembly. Upstream Node 24.20.0 (the same V8 13.6 as the pinned nodejs-mobile) has JSPI without flags and runs unkernel (section 15.1); so does nodejs-mobile's `armeabi-v7a` build on the reference device, started from a plain executable (section 15.2), and inside the NSH-packaged APK (`docs/milestones/m0-m1.md`, R1). [verified] |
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

Entry `App.tsx`; behavior in the [`terminal`](../openspec/specs/terminal/spec.md)
spec. Design points:

- Terminals use `<Terminal>` from `nsh/base` (`onData`, `onResize`,
  `ref.write`); it sends only committed IME text. [verified: nsh.dev
  `elements/terminal`; Chinese input on the reference device]
- The UI connects with the `websocket` standard module (`connect(url,
  { headers })`), which can send an `Authorization` header on native hosts;
  the global `WebSocket` cannot set headers. [verified: nsh.dev
  `modules/standard-modules`]
- `app/nsh.json` grants the local WebSocket. NSH's `http[].port` is a fixed
  number (missing = any port) and Node listens on an ephemeral port, so the
  grant omits the port and the token protects the channel. [verified: nsh.dev
  `docs/sandbox-and-capabilities`; decision]
- Android's cleartext policy and NSH's native WebSocket: `ws://127.0.0.1`
  works on Android 8.1, where the policy does not apply; Android 9+ is
  [unverified] (R8). If it is blocked there, move to the Unix socket
  (section 6.1) rather than enabling cleartext app-wide.
- Limits that matter on Android [verified: nsh.dev standard modules]:
  `fs/promises` is unavailable on Android (`ERR_FEATURE_UNAVAILABLE_ON_PLATFORM`);
  `process.spawn` works on desktops only; at most 32 WebSockets per VM and
  8 MiB per message. Files and native calls go through the Rust nshm.

### 4.2 Rust nshm `ext/node-host`

An nshm crate with `#[native_module("node-host")]` exporting the module
`NodeHost` with `start(): Promise<string>` to TSX. [verified: NSH 0.9.0 nshm
API, M0] Its behavior (one start per process, retryable vs. permanent
failures, the 60 s deadline, bundle extraction, directories, argv, the
readiness handshake, stdio) is specified in
[`node-host`](../openspec/specs/node-host/spec.md). The reasons behind it:

- **Directories** [decision]: resolved through JNI from
  `ndk_context::android_context()` (NSH initializes `ndk-context`; never call
  `initialize_android_context`) [verified: nsh.dev `docs/android`].
  `no_backup` holds the bundle, the handshake and device-bound state (later:
  keys, data disks); the cache dir holds `TMPDIR` and the V8 compile cache.
  `getFilesDir()` is not used because it is included in auto-backup.
- **Startup state machine** [decision]: `Idle → Starting(generation) →
  Ready | Idle (retryable) | Fatal`. Only the current generation may call
  `node::Start`; the check and the transition are one atomic step, so a
  timed-out attempt cannot start a second Node. Failures after `node::Start`
  are permanent because Node cannot run twice in one process [verified: fork
  `docs/FAQ.md`].
- **The bundle is one tar asset** because Android's `AAssetDir` does not
  list subdirectories; its SHA-256 names the target directory, so
  same-version development installs re-extract when the content changes.
- **Stdio** [decision]: Android app processes start with fd 1/2 on
  `/dev/null`, so Node's output is piped and drained; only the
  `debug-stdio` feature forwards it, because ordinary builds must not log
  terminal data (section 6.4).
- **No `setenv`, no `chdir`** [decision]: both are process-wide and unsafe
  in a multi-threaded process; Node gets absolute paths in argv and the
  bootstrap sets `process.env` (section 4.4).
- **Calling `node::Start`**: `libnode.so` exports `node::Start(int, char**)`
  as `_ZN4node5StartEiPPc`; Rust loads it with `dlopen` (`libloading`) and
  calls it through a C-ABI function pointer, with argv in one contiguous,
  leaked buffer (libuv requires contiguous strings) and `argv[argc] ==
  NULL`. [verified: works on `armeabi-v7a`, R4; contiguous argv: fork
  `mobile-src/tools/mobile-test/android/testnode/app/src/main/cpp/native-lib.cpp`]
  If the pointer call ever misbehaves on another ABI, add the three-line C++
  shim the fork's `native-lib.cpp` uses, built with NDK r27d.
- **The 8 MiB thread stack**: V8's own `--stack-size` is left at its
  default.
- `process.exit()` and Node's default handling of an uncaught exception or
  unhandled rejection never return to `node::Start`'s caller: they leave
  through libc `exit()` and end the app process [verified: fork
  `native-lib.cpp` comment]. Hence the bootstrap's fatal state (section 6.3).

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
  `toolchains/llvm/prebuilt/<host>/sysroot/usr/lib/<triple>/` (`arm-linux-androideabi`
  for `armeabi-v7a`, `aarch64-linux-android` for `arm64-v8a`),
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

`main.mjs` (bootstrap) runs first and imports nothing else statically, so
the environment is in place before any dependency reads it; `src/app.mjs` is
the bridge and the guest. Behavior: [`node-host`](../openspec/specs/node-host/spec.md)
(bootstrap, readiness, fatal state),
[`local-bridge`](../openspec/specs/local-bridge/spec.md) and
[`guest-lifecycle`](../openspec/specs/guest-lifecycle/spec.md). The reasons
behind it:

- `TMPDIR` and `HOME` are set in `process.env` by the bootstrap: Android has
  no `/tmp`, Node's `os.tmpdir()` returns `/tmp` when `TMPDIR`/`TMP`/`TEMP`
  are unset, and `os.tmpdir()`/`os.homedir()` follow `process.env` at call
  time. [verified: Node 24.20.0 on desktop; fork `docs/EMBEDDING.md`] These
  writes happen on the Node thread; the residual multi-threading risk is
  accepted.
- `tls.setDefaultCACertificates()` for a private CA (`--ca`), because Node
  trusts only its bundled Mozilla roots, not the device store. [verified:
  Node 24.20.0; fork `docs/FAQ.md`]
- The WebSocket server is the `ws` package: Node 24 has a WebSocket client
  but no server. The open listener keeps the event loop alive.
- Guest memory steps down from 384 MiB: the Node default of 2048 is too much
  for a phone, and on the 32-bit reference device the app process cannot
  allocate 384 MiB of wasm memory, although a plain executable can (R13).
  The host never gets guest memory back until the kernel stops (no balloon).
  [verified: unkernel README; `docs/milestones/m0-m1.md`]
- No guest `net` in M0 to M2. From M3: `net: wispBackend("wss://<server>/wisp/",
  { headers: { Authorization: "Bearer <device token>" } })`. Never
  `directBackend()` in production (section 9). [decision]
- Inline mode, one CPU. `worker: true` and `cpus > 1` depend on
  `worker_threads` under nodejs-mobile [unverified; later, R10].
- One pty per session (`vm.spawn()`): the guest program waits while nobody
  reads its output, which gives natural backpressure. [verified: unkernel
  README "Run programs"]
- A second `createKernel()` in the same Node process works, so a guest exit
  is recoverable without restarting Node. [verified: on desktop and on the
  reference device after `halt` and `panic`]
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
  └─ NodeHost.start()                                  (node-host spec)
       ├─ resolve dirs via JNI, extract the bundle if needed
       ├─ delete run/, generate token + nonce, stdio pipes
       ├─ thread "node" (8 MiB): node::Start(argv)
       │     main.mjs: env, compile cache, CA, fatal handlers,
       │               listen 127.0.0.1:0, import src/app.mjs, write run/ready.json
       │     src/app.mjs: checkSupport(), createKernel() → boot (in the background)
       └─ wait for run/ready.json with the matching nonce (60 s) → {port, token}
TSX: connect ws://127.0.0.1:<port>/ with Authorization: Bearer <token>
Node → TSX: hello {v:1, vm:{state}, sessions}                (local-bridge spec)
TSX, once the guest is ready and the terminal has a size: open → opened, or attach
```

## 6. Local protocol (TSX ↔ Node), version 1

What is built is specified in
[`local-bridge`](../openspec/specs/local-bridge/spec.md) (the PoC subset of
v1). This section keeps the transport decision, the parts of the v1 design
that are planned but not built, and the logging policy.

### 6.1 Transport

- M0 to M2: a WebSocket on `127.0.0.1`, ephemeral port, bearer token checked
  at the HTTP upgrade. [decision] Other apps on the device can reach the
  port; the 256-bit token is the only protection, which is acceptable only
  while builds carry no credentials.
- **Before any build that carries real credentials (M3 onward), the TCP
  channel is replaced by a Unix socket between Rust and Node, with the nshm
  exposing the stream to TSX**, so nothing listens on a port that other apps
  on the device can reach. [decision]

### 6.2 Planned, not built (M5 unless noted)

The PoC scope of M2 (agreed 2026-12-12) moved these parts of the v1 design
out of M2. They become specs only when an OpenSpec change builds them.

- **Handshake limits**: at most 4 pending handshakes, with a 5 s deadline
  starting when the TCP connection is accepted; over the limit the socket is
  closed at once, and HTTP 503 is sent only after a complete request. (Moot
  once the Unix socket replaces TCP in M3.)
- **Request ordering and versioning**: `rid` strictly increasing per
  connection (`error bad_rid` otherwise); a `hello` version mismatch closes
  with code 4000.
- **Several sessions in the UI** (Node already allows 8).
- **Reattach by byte offset**: `out` carries `off` (UTF-8 bytes of the
  decoded text); a 256 KiB ring per session, cut at character boundaries;
  `{t:"attach", rid, id, from}` replays from `max(from, ring start)`, with
  `{t:"gap", id, from, to}` first if output was lost and `attached` carrying
  `off`. The PoC replays a 64 Ki-character ring without offsets.
- **Retention grace period**: a pty survives a socket drop for 5 minutes,
  then is hung up. In the PoC sessions live until the shell or the guest
  ends.
- **Backpressure, full form**: one connection-wide send queue for replay and
  live output, pausing all ptys above 1 MiB and resuming below 256 KiB,
  round-robin; input capped at 1 MiB per session (`error input_overflow`).
  NSH's `websocket` module also stops network reads while 8 messages or
  8 MiB are unread [verified: nsh.dev standard modules].
- **Fatal state, full form**: reject `open`, `attach` and `reboot` explicitly
  (the PoC closes the connection right after `hello` instead).
- **Kernel log lines** to the UI (`{t:"kernel", line, important}`, unkernel
  `ConsoleRouter`).
- **`{t:"step", …}`** UI step events for the audit stream (M4).
- **Responsiveness gate**: input echo within 200 ms while
  `yes > /dev/null` runs (measured 3–35 ms on the Node side in M2, but not
  end to end).

### 6.3 Fatal state

An uncaught exception or unhandled rejection in Node would end the app
process (section 4.2), so the bootstrap turns it into a permanent fatal
state that the bridge reports and the UI shows as "restart the app". The
exact behavior is in the `node-host` and `local-bridge` specs. [decision]

### 6.4 Logging policy

Ordinary builds log structured lifecycle events only. Never log message
payloads, terminal input or output, tokens or credentials. Uncaught errors
are reported as `{code, message}`, the message truncated to 200 characters,
no stack. Stacks and raw stdio forwarding (`debug-stdio`, section 4.2)
require the debug build flag. Until a lint rule exists, this is a review
checklist item. PoC builds enable `debug-stdio` and log the M1 check
results (command output included) and echo timings; release builds must not.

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
| Heap cap | `--max-old-space-size=192` in argv (an absolute old-generation limit; the `-percentage` form scales from total device RAM, since Android has no per-app limit for it to read). M0 on the reference device: `heap_size_limit` 240 MiB; a baseline run without the flag is not measured yet [verified: `docs/milestones/m0-m1.md`] |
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
  app process (section 4.2); the bootstrap's handlers turn the last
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
| unkernel | npm `unkernel@0.3.0-261208-e33fa0c` (`dist/unkernel.wasm`, 13,323,399 bytes, SHA-256 `d22b3b9da315ac1ac3f4553eb3df3b9f3387d5ca4d62182189722f44e3f1085e`; zero runtime dependencies), locked in `node-project/package-lock.json` | npm; file hash [verified: locked package, 2026-12-17]. N1 extracts it with `scripts/fetch-unkernel.sh` (npm integrity of the tarball, then the file hash) |
| Alpine image | `https://github.com/pithings/unkernel/releases/download/v0.3.0-261208-e33fa0c/alpine.erofs`, 4,046,848 bytes, SHA-256 `dc82c43f120ba8e0ff9444dc80da489519c8e97fcd9c979b99630e12f297046a`, image `alpine-3.24.4-aec4c39d8fbadfdc`. Bundled in the APK, never downloaded at run time | the release's `distros.json` [verified] |
| `ws` | 8.23.2, locked in `package-lock.json` | npm |
| w2c2 (N1) | commit `b0df88f5f877aed16eae32b1699c55cd0b4d2027` (2026-12-09), MIT, with this repo's patches `ext/unkernel-native/patches/w2c2-*.patch` (0001 a function-entry hook for the stack check; 0002 `const` function-export tables; 0003 a `stackLimit` field in `wasmModuleInstance`). Built by `scripts/fetch-w2c2.sh` into `vendor/w2c2` | https://github.com/turbolent/w2c2 |
| wasmi (N1) | 2.0.6, MIT/Apache-2.0. Pinned ahead of use (tasks 9.x); `scripts/check-env.sh --n1` checks `ext/unkernel-native/Cargo.lock` once it is a dependency | crates.io |
| NSH CLI | **0.9.0** (tag `v0.9.0`, commit `24aaed6cad66d4456cbaae5145694dd9c1aafae0`), installed with `curl -fsSL https://nsh.dev/install.sh \| NSH_VERSION=v0.9.0 sh` (the script checks the archive's SHA-256). Not Homebrew and not `nsh update`, which follow the latest release. The running CLI selects the native runtime, so the CLI version is the pin | nsh.dev `docs/installation` [verified] |
| Rust | 1.99.1 (`rust-toolchain.toml`), targets `armv7-linux-androideabi` (PoC, `armeabi-v7a`) and `aarch64-linux-android` (later, `arm64-v8a`) | rustup |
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

## 10. Repository layout

```
al-mobile-runtime/
├── AGENTS.md                  rules for agents working here
├── README.md
├── docs/
│   ├── architecture.md        this document
│   ├── milestones/            device records per milestone
│   └── plans/                 hand-off plans
├── openspec/
│   ├── config.yaml            OpenSpec project rules (markers, one source per rule)
│   ├── specs/                 behavior as built, one directory per capability
│   └── changes/               proposals in progress; archive/ once merged
├── .agents/skills/, .claude/skills/   OpenSpec workflow skills (generated by `openspec init`)
├── app/                       the NSH app; `nsh package` runs here
│   ├── App.tsx
│   ├── nsh.json, nsh.lock
│   └── ext/node-host/         Rust nshm
│       ├── Cargo.toml         [package.metadata.nsh.android] libraries
│       ├── src/lib.rs, src/android.rs
│       └── android/node-host.aar      generated, gitignored
├── node-project/              the Node bundle (section 4.3 layout)
│   ├── main.mjs
│   ├── src/app.mjs
│   ├── package.json, package-lock.json
├── rust-toolchain.toml
├── scripts/
│   ├── env.sh                 shared paths; build outputs on local disk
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

## 11. iOS and the native host (planned, N1)

iOS forbids JIT for third-party apps, so nodejs-mobile runs V8 jitless on iOS.
There it has no native WebAssembly and installs the pure-JS polywasm polyfill
[verified: fork `docs/FAQ.md`, `docs/CHANGELOG.md`]. polywasm has no JSPI and
would be far too slow for unkernel.

iOS is therefore served by a Node-free native host, milestone N1 (owner
decision, 2026-12-17; iOS first, then Android arm64). The pinned
`unkernel.wasm` is translated to C with w2c2 and linked into the signed app.
Kernel tasks run on fibers instead of JSPI, and wasm obtained at run time
(kwemu JIT modules, downloaded modules) runs in the wasmi interpreter. The
design, the alternatives rejected (WAMR AOT, Wasmtime, interpreting the whole
kernel, WKWebView) and the gates are in
[`openspec/changes/native-host-w2c2-wasmi`](../openspec/changes/native-host-w2c2-wasmi/).
The Android app keeps the Node host through N1 and until a later migration
change. [decision; unverified until N1's gates pass]

## 12. Milestones

Each milestone ends with a short record in `docs/` of what was verified, on
which device and Android version. From M3 on, a milestone's behavior is built as an
OpenSpec change (`openspec/changes/`) and merged into `openspec/specs/` when
it is archived. M0 to M2 are hermetic (section 3).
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
| N1 | Native host without Node, iOS first then Android arm64 (planned; runs alongside M3 to M5; section 11) | Gates in order, measurement-only (no pass thresholds yet, owner decision 2026-12-17): G1 w2c2 translates, compiles and links the pinned kernel; G2 M1 checks and differential tests against Node on macOS arm64; G3 M1 checks on an iPhone with a release signature and no executable memory created after launch; G4 the same on an Android arm64 device; G5 paired `off`/`interp` measurements for kwemu modules. Record: `docs/milestones/n1.md` |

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
| R8 | NSH native WebSocket and Android's cleartext policy | **mitigated** (`docs/milestones/m3.md`): loopback TCP replaced by app-private Unix socket `bridge.sock` bridged through `ext/node-host` | Closed in M3 PR A |
| R9 | Does NSH write to stdout/stderr (affected by our `dup2`)? | verified: NSH logs to logcat (tag `nsh`) and still appears | M0 |
| R10 | `worker_threads` / SMP under nodejs-mobile | unverified | After M1, optional |
| R11 | Is `/proc/sysrq-trigger` available in unkernel to induce a guest panic? | verified: `echo c > /proc/sysrq-trigger` → `exited {kind:"panic"}` | — |
| R13 | 32-bit app processes cannot allocate a 384 MiB wasm memory (address space) | verified on the reference device | Guest memory steps down to 256 MiB; record the limit per device |
| R12 | CPU-bound guest work on the reference device is slow: `seq 100000 \| sort -r` took 66 s (section 15.2). The JIT tier is active on 32-bit V8 (85 blocks compiled, none failed); the device is roughly 30 times slower than the macOS arm64 host | measured inside the APK (`docs/milestones/m0-m1.md`) | Record; not a gate unless O3 says so |
| R14 | Does w2c2 translate the pinned kernel into C that compiles, links and runs with runtime checks on? (N1, `openspec/changes/native-host-w2c2-wasmi`) | **verified on macOS arm64** (Apple M4 VM, macOS 27.2.1, 2026-12-17): the kernel instantiates, its start function runs, `linux_banner` reads "Linux version 7.3.8+", and `_start` runs until its first host import (`docs/milestones/n1.md`) | G1 |
| R15 | Fiber task switching (`wasm_switch_to`) and stack exhaustion in the native host | partly verified: a per-function stack check traps before the guard page on macOS arm64 (G1); fiber switching unverified | G2 |
| R16 | Android performance of the w2c2 kernel and wasmi without V8's JIT | unverified | G4 |
| R17 | wasmi's shared-memory API (one `GuestMemory` owner, design D5) and bounded reclamation of the engine generations that hold kwemu-generated modules sharing guest memory (design D6, task 9.4) | unverified | G5 |

### 13.2 Owner items

| # | Item | Blocks |
|---|---|---|
| O2 | **Test devices.** Resolved 2026-12-12: the reference device is a **Lenovo StarView** (`lineage_starfire`, LineageOS 15.1 unofficial, Android 8.1 / API 27, Snapdragon `msm8953` with a 32-bit kernel 3.18 `armv7l`, ABI `armeabi-v7a` only, 8 cores, 1.9 GB RAM), reached by network adb over Tailscale at `lenovo-starview.taila80d32.ts.net:5555` | — |
| O3 | **M1 thresholds**: pass numbers for boot time and RSS, or M1 as measurement-only | M1 |
| O4 | **Server side**: who designs and runs the Wisp proxy (device auth), the recording bastion and the target-side control that rejects direct access | M3 |
| O5 | **Licenses**: notices and source-offer obligations for the GPL-2.0 kernel and busybox (unkernel base) and the Alpine packages in the APK | Any external distribution |
| O6 | **App Store guideline 2.5.2**: whether interpreting downloaded wasm (wasmi, N1) is acceptable for an App Store build | N1 on iOS before any App Store submission |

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

