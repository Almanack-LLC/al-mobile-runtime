# node-host Specification

## Purpose

Start the embedded Node.js (nodejs-mobile) inside the NSH app once per
process, and hand the UI the address and token of Node's local bridge. Covers
the native module `NodeHost` (`app/ext/node-host`) and the Node bootstrap
(`node-project/main.mjs`), as built for the PoC (M0 to M2).

Markers: `[verified: …]` without a device named means checked on the
reference device, Lenovo StarView, Android 8.1 / API 27, `armeabi-v7a`, and
recorded in `docs/milestones/m0-m1.md` (2026-12-12). "Code review" means
checked against the source only. Rationale: `docs/architecture.md` sections
4.2 to 4.4 and 7.

## Requirements

### Requirement: One start per process

`NodeHost.start()` SHALL start Node at most once per app process and SHALL
resolve to the JSON text `{"port": <number>, "token": "<hex>"}`. Later
callers, including a UI mounted again in the same process, SHALL get the same
result without starting Node again. [verified: M0; the M2 remount,
`docs/milestones/m2.md`]

#### Scenario: UI mounted again while Node runs

- **WHEN** the UI is mounted a second time in the same process and calls `NodeHost.start()`
- **THEN** it receives the same `port` and `token` as the first caller, and no second Node is started

### Requirement: Concurrent callers share one attempt

A call made while an attempt is in progress SHALL wait for that attempt
instead of starting another. If the attempt succeeds or fails permanently,
the waiting call SHALL get that result; if it fails retryably, the waiting
call SHALL start the next attempt. [decision; code review]

#### Scenario: Second caller during startup

- **WHEN** a caller calls `NodeHost.start()` while another caller's attempt is in progress and that attempt succeeds
- **THEN** both receive the same `port` and `token`

### Requirement: Retryable failures before Node starts

A failure before Node's entry point is called (JNI, storage, bundle
extraction, loading `libnode.so`, spawning the Node thread) SHALL reject the
call and leave the host ready for a new attempt on the next call.
[decision; code review; not exercised on a device]

#### Scenario: Extraction fails

- **WHEN** the bundle cannot be extracted (for example, storage is full)
- **THEN** the call rejects with an error and a later call starts a new attempt

### Requirement: Permanent failure after Node starts

Once Node's entry point has been called, the only outcomes SHALL be ready or
a permanent failure, and every later call SHALL reject with the same error
asking for an app restart. Node is never started twice in one process. If
`node::Start` returns, the host SHALL log the exit code and SHALL NOT abort
the process. [decision; Node cannot run twice: fork `docs/FAQ.md`]

#### Scenario: Node's entry point returns

- **WHEN** `node::Start` returns (Node's event loop ended)
- **THEN** the app keeps running and every later `NodeHost.start()` rejects with "restart the app"

### Requirement: Startup deadline

A call SHALL wait at most 60 s. A call whose wait runs out while the attempt
is still running SHALL get a retryable timeout error; the attempt continues,
and a new one begins only after it has settled. If Node was started but has
not reported ready within 60 s, the attempt SHALL fail permanently.
[decision; code review]

#### Scenario: Node never reports ready

- **WHEN** Node was started but writes no matching readiness record within 60 s
- **THEN** the attempt fails permanently and later calls reject with the same error

### Requirement: Bundle extraction by content hash

The Node bundle SHALL be shipped as the APK asset `nodejs-project.tar` with
its SHA-256 in the asset `nodejs-project.sha256`, and extracted to
`<noBackupFilesDir>/node/bundle-<sha256>/`. A directory for the current hash
that holds `main.mjs` SHALL be reused. A stamp that is not 64 hex digits
SHALL fail the attempt (retryable). [verified: extraction 331–355 ms on a
cold start]

#### Scenario: Development install with changed content

- **WHEN** an APK with the same version but a different bundle is installed
- **THEN** the new hash names a new directory and the bundle is extracted there

#### Scenario: Second start of the same APK

- **WHEN** the app starts again and `bundle-<sha256>/main.mjs` exists
- **THEN** nothing is extracted

### Requirement: Atomic extraction and cleanup

Extraction SHALL write to a temporary directory and rename it into place only
when complete, so an interrupted extraction is never used. After a
successful extraction, bundle directories with other hashes SHALL be
removed. [decision; code review]

#### Scenario: Extraction interrupted

- **WHEN** the process dies during extraction
- **THEN** no `bundle-<sha256>/` exists for that hash and the next start extracts again

### Requirement: App directories

The host SHALL resolve the app's directories through the Android `Context`:
`getNoBackupFilesDir()` for the bundle, the handshake directory `node/run/`
and `HOME`; `getCacheDir()` for `node-tmp/` (`TMPDIR`) and
`node-compile-cache/`. It SHALL NOT use `getFilesDir()`, which is included in
auto-backup. [verified]

#### Scenario: Temp and home inside Node

- **WHEN** code in Node calls `os.tmpdir()` and `os.homedir()`
- **THEN** they return `/data/user/0/com.almanack.almobileruntime/cache/node-tmp` and `/data/user/0/com.almanack.almobileruntime/no_backup`, and a file can be written in the temp directory

### Requirement: No process-wide changes from the host

The host SHALL NOT call `setenv` or `chdir`; both are process-wide and unsafe
in a multi-threaded process. Everything Node needs SHALL be passed in argv as
absolute paths, and the bootstrap sets `TMPDIR` and `HOME` from them in
`process.env`. [decision; code review]

#### Scenario: Environment of the app process

- **WHEN** Node has started
- **THEN** the host has not changed the process environment or working directory

### Requirement: Node invocation

Node SHALL run on its own thread with an 8 MiB stack, through the exported
`node::Start(int, char**)` of `libnode.so`, with argv in one contiguous
buffer ending in a NULL pointer: `--max-old-space-size=192`, the bundle's
`main.mjs`, then `--token`, `--nonce`, `--run-dir`, `--tmp-dir`, `--home` and
`--compile-cache`. [verified: `node::Start` through a C-ABI pointer works
(R4)]

#### Scenario: Heap limit

- **WHEN** Node has started
- **THEN** `process.execArgv` is `["--max-old-space-size=192"]` and the V8 heap limit is 240 MiB

### Requirement: Fresh secrets per attempt

Each attempt SHALL generate a new random token (256 bits, 64 hex digits) and
launch nonce (128 bits, 32 hex digits). The token SHALL NOT be logged. The
bootstrap SHALL also accept `--ca=<pem file>` to trust a private CA, which
the host does not pass in the PoC. [decision; code review]

#### Scenario: Two attempts

- **WHEN** a retryable failure is followed by a new attempt
- **THEN** the new attempt uses a token and nonce different from the first

### Requirement: Readiness handshake

The host SHALL delete `run/` before starting Node. The bootstrap SHALL set
`TMPDIR` and `HOME`, enable the compile cache, install the fatal-error
handlers, listen on `127.0.0.1`, load the application, then write
`run/ready.json` (temp file + rename) with `{nonce, pid, port}`. Readiness
SHALL NOT wait for the guest to boot. [verified: M0]

#### Scenario: Ready

- **WHEN** the bootstrap has written `ready.json` with the current nonce and a port
- **THEN** `NodeHost.start()` resolves `{port, token}` while the guest may still be booting

#### Scenario: Stale record

- **WHEN** `run/ready.json` holds a nonce from another attempt
- **THEN** the host ignores it and keeps waiting for the current nonce

### Requirement: Readiness failure

If loading the application fails, the bootstrap SHALL write
`{nonce, pid, error: {code: "import_failed", message}}` instead of the port,
and the host SHALL fail the attempt permanently with that error. [decision;
code review]

#### Scenario: The application fails to load

- **WHEN** importing `src/app.mjs` throws
- **THEN** `NodeHost.start()` rejects permanently with the `import_failed` error

### Requirement: Node stdio

The host SHALL, once per process, point fd 1 and 2 (on `/dev/null` in an
Android app process) at pipes drained by reader threads that never write to
fd 1 or 2. With the `debug-stdio` build feature each line SHALL go to the log
under target `node-stdio`; without it, lines SHALL be discarded. NSH's own
logging SHALL keep working. [verified: R9]

#### Scenario: NSH logs after the redirect

- **WHEN** Node is running with fd 1 and 2 redirected
- **THEN** NSH's log lines still appear under logcat tag `nsh`

#### Scenario: Build without debug-stdio

- **WHEN** the nshm is built without `debug-stdio` (PoC builds enable it in `app/nsh.json`)
- **THEN** Node's stdout and stderr are drained and none of it reaches the log

### Requirement: Node never exits

Code in Node SHALL NOT call `process.exit()`. An uncaught exception or
unhandled rejection SHALL NOT end the process: the bootstrap's handlers SHALL
record one fatal state `{code, message}` (`uncaught_exception` or
`unhandled_rejection`, message cut to 200 characters, no stack) and notify
the bridge (`local-bridge` spec). [decision; not exercised on a device]

#### Scenario: Uncaught exception in Node

- **WHEN** an exception escapes to Node's top level
- **THEN** the app process keeps running, the fatal state is recorded once, and the UI is told to restart the app
