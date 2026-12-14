# guest-lifecycle Specification

## Purpose

How Node boots, runs, loses and reboots the unkernel guest (the pinned Alpine
image), and the diagnostics it records, as built for the PoC (M0 to M2).
Implemented in `node-project/src/app.mjs`.

Markers: `[verified: …]` without a device named means checked inside the
NSH-packaged APK on the reference device, Lenovo StarView, Android 8.1 /
API 27, `armeabi-v7a`, and recorded in `docs/milestones/m0-m1.md`
(2026-12-12). "Code review" means checked against the source only.
Measurements live in that record, not here. Rationale and risks:
`docs/architecture.md` sections 4.4, 12 and 13 (R1, R6, R11, R12, R13).

## Requirements

### Requirement: Support check before boot

After the bridge is listening, Node SHALL run unkernel's `checkSupport()`,
record the result as the check `checkSupport`, and boot the guest only if it
reports `ok`. Otherwise the guest state SHALL become `failed` with
`error: {code: "unsupported", message: <problems>}`. [verified: `ok`, with
`wasm`, `bigint`, `jspi` and `memory64` all true]

#### Scenario: Runtime lacks JSPI

- **WHEN** `checkSupport()` reports a problem
- **THEN** no guest is booted and `hello` reports `vm.state: "failed"` with code `unsupported`

### Requirement: Hermetic guest from the bundled image

Node SHALL boot the guest from the bundled image `distro/alpine.erofs` (the
image pinned in `docs/architecture.md` section 8), never downloaded at run
time, with the root an overlay over an in-memory upper layer, in inline mode
with one CPU, and with **no guest network** in M0 to M2. [decision]

#### Scenario: Network in the PoC

- **WHEN** a program in the guest tries to open a network connection
- **THEN** it fails, because the guest has no network backend

### Requirement: Stepped-down guest memory

Node SHALL try guest memory sizes of 384, 256, 192 and 128 MiB in that order,
record each attempt as a check, and use the first that succeeds. If all
fail, the guest state SHALL become `failed` with code `boot_failed`.
[verified: 384 MiB always fails in the app process, R13]

#### Scenario: Boot on the reference device

- **WHEN** the guest boots on the reference device
- **THEN** the 384 MiB attempt fails with `WebAssembly.Memory(): could not allocate memory`, the 256 MiB attempt succeeds, and the guest state becomes `ready`

### Requirement: The guest is the pinned Alpine on aarch64

The booted guest SHALL run aarch64 user space from the pinned image.
[verified: M1]

#### Scenario: Identity checks

- **WHEN** `uname -a`, `cat /etc/alpine-release` and `mount | grep ' / '` run in the guest
- **THEN** `uname` exits 0 with `aarch64`, the release is `3.24.4`, and `/` is an overlay with `lowerdir=/kw/layer:/kw/distro`

### Requirement: Guest exit

When the guest ends for any reason (unkernel exit kinds `halt`, `panic`,
`trap`, `fatal`, `stopped`), Node SHALL end every session (each gets
`{t:"end", id, type:"vm_exited"}`), set the guest state to `exited` with
`{kind, code, reason}`, and send `exited`. Node itself SHALL keep running.
[verified: `halt` and `panic`; other kinds by code review]

#### Scenario: Clean poweroff

- **WHEN** `poweroff` runs in the guest
- **THEN** Node reports `exited` with `{kind:"halt", code:0}`

#### Scenario: Guest panic

- **WHEN** `echo c > /proc/sysrq-trigger` runs in the guest
- **THEN** Node reports `exited` with `{kind:"panic", code:253, reason:"panic: sysrq triggered crash"}` (R11)

### Requirement: Reboot in the same Node process

After the guest has ended, `reboot` SHALL boot a fresh guest in the same Node
process, with the same memory steps, and the fresh guest SHALL work.
[verified: after `halt` and after `panic`]

#### Scenario: Reboot after a guest panic

- **WHEN** the guest has panicked and a reboot is requested
- **THEN** a fresh guest boots (384 MiB fails, 256 MiB succeeds) and `uname -m` prints `aarch64`

### Requirement: M1 self-test on request

On `{t:"selftest", rid}` with a guest running, Node SHALL run the M1
sequence, report each step as `{t:"check", name, ok, detail, ms}`, and end
with `{t:"selftest_done", rid}`. Without a guest it SHALL answer
`error no_vm`. It is a PoC diagnostic, not a product feature. [verified:
`docs/milestones/m0-m1.md` "Lifecycle and measurements"]

#### Scenario: Self-test on a ready guest

- **WHEN** the client sends `selftest` while the guest is ready
- **THEN** Node runs, in order: the identity checks, `seq 20000 | sort -r | head -1` (→ `9999`), `vm.stats()`, 96 MiB written to `/tmp`, memory (`VmRSS`, `VmHWM`), `poweroff` and reboot, a guest panic and reboot, memory at the end; then sends `selftest_done`

### Requirement: Runtime diagnostics

At startup Node SHALL collect, log and send to each client in `diag`: the
Node, V8 and nodejs-mobile versions, `process.arch`, `execArgv`, the V8 heap
limit, `os.tmpdir()` and whether a file can be written there,
`os.homedir()`, and whether JSPI (`WebAssembly.Suspending`,
`WebAssembly.promising`) is present. [verified: M0]

#### Scenario: First connection

- **WHEN** the UI connects
- **THEN** `diag` reports node `24.20.0`, v8 `13.6.233.17-node.53`, mobile `24.20.0-0`, arch `arm`, and `jspi: true`
