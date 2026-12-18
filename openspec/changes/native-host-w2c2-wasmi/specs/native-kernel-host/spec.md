# Spec Delta

## Purpose

Runs the unkernel kernel (`unkernel.wasm`) as signed native code inside an iOS
or Android app, with no Node.js or JavaScript engine, and provides natively
the host services that unkernel's TypeScript host provides on Node.

Markers: every requirement here is designed, not built (milestone N1,
`docs/architecture.md` section 12). Device checks will name the device, OS
version and record file under `docs/milestones/`.

## ADDED Requirements

### Requirement: Kernel built into the app as native code

The app SHALL contain the pinned `unkernel.wasm` (the version and SHA-256 in
`docs/architecture.md` section 8) translated to C at build time and compiled
into the signed app binary. At run time the app SHALL NOT load, compile or
interpret the kernel's wasm bytecode, and SHALL NOT need executable memory
created at run time. [decision]

#### Scenario: iPhone without JIT entitlement

- **GIVEN** a release-signed build installed on an iPhone with no debugger attached, whose entitlements include no JIT or dynamic-codesigning entitlement
- **WHEN** the guest boots and runs a shell command
- **THEN** the kernel runs and the test build's `mmap`/`mprotect` wrapper records no executable request

#### Scenario: Android without executable requests

- **GIVEN** a test build on an Android arm64 device
- **WHEN** the guest boots and runs a shell command
- **THEN** the `mmap`/`mprotect` wrapper records no executable request from the host

#### Scenario: Pinned kernel changes

- **WHEN** the pinned `unkernel.wasm` hash does not match the vendored file at build time
- **THEN** the build fails before generating C

#### Scenario: Bundled boot data

- **GIVEN** the app built from the pinned `unkernel.wasm`
- **WHEN** the guest boots with no initrd or command line from the caller
- **THEN** it uses the initrd and command line carried in that file's `unkernel.initrd` and `unkernel.cmdline` sections, as the JS host does

### Requirement: No JavaScript engine

The native host SHALL run the guest without Node.js, V8, JavaScriptCore or a
WebView. [decision]

#### Scenario: Library inspection

- **WHEN** the iOS or Android build is inspected
- **THEN** it contains no `libnode`, no V8 and no WebKit dependency for the guest

### Requirement: Same guest behavior as the Node host

On the pinned Alpine image, the native host SHALL pass the M1 boot checks
used for the Node host: `uname -a` exits 0 and reports `aarch64`,
`/etc/alpine-release` is `3.24.4`, and `/` is an overlay with `/kw/distro`
in its lower directories. [unverified]

#### Scenario: Boot on each target

- **WHEN** the guest boots on macOS arm64, an Android arm64 device or an iPhone
- **THEN** the three M1 checks pass and the record names the device and OS version

#### Scenario: Differential output

- **WHEN** the same command list runs on the native host and on Node 24 with the same pinned kernel and image
- **THEN** the exit codes and outputs match, except for timings, random values and clocks

### Requirement: Task switching without JSPI

`wasm_switch_to(prev, next, isNew, prevDead)` SHALL behave as in the pinned
JS host. A new task starts in `ret_from_fork(prev, next)` on its own stack.
A resumed task's pending `wasm_switch_to` returns `prev`. Unless `prevDead`
is set, `prev` stays parked. Any number of tasks MAY be parked at once.
[decision]

#### Scenario: Many processes

- **WHEN** the guest runs `for i in $(seq 1 200); do sh -c 'true' & done; wait`
- **THEN** every child exits, the shell returns and the number of live host stacks returns to its value before the loop

#### Scenario: Dead task

- **WHEN** a switch marks the previous task as dead
- **THEN** that task is never resumed and its stack is released by another stack before any further guest work

#### Scenario: Unknown task

- **WHEN** a switch names a task that is neither new nor parked
- **THEN** the guest ends with a reported error and the app keeps running

### Requirement: Idle wait and exit

`poll_oneoff` SHALL return at once when a subscription is ready. Otherwise
it SHALL block until the earliest clock deadline, an I/O completion or a host
wakeup, whichever comes first. `sched_yield` SHALL return success without
switching tasks. `proc_exit` SHALL end the guest and never return.
[decision]

#### Scenario: Timer without I/O

- **WHEN** the guest runs `sleep 2` with no other activity
- **THEN** the command returns after 2 s plus at most a recorded tolerance, and the kernel thread used no CPU while it waited

#### Scenario: Input wakes the idle kernel

- **WHEN** the guest is idle in a shell and the app writes a line to the session
- **THEN** the shell echoes it without waiting for a timer

### Requirement: Kernel traps are contained

A kernel trap SHALL end the guest with a reported error: an out-of-bounds
access, `unreachable`, a bad indirect call, a host-import failure, or stack
exhaustion detected before the guard page. It SHALL NOT crash the app or
unwind across a foreign-function boundary. A new guest SHALL be bootable in
the same process. [unverified]

#### Scenario: Guest panic then reboot

- **WHEN** the guest runs `echo c > /proc/sysrq-trigger`
- **THEN** the host reports the guest as exited with kind `panic`, and a new boot in the same process passes the M1 checks

#### Scenario: Deep recursion

- **WHEN** kernel code recurses past the fiber's stack limit
- **THEN** the guest ends with a stack-exhaustion trap, the app keeps running and the next boot works

#### Scenario: Deep fiber parked

- **WHEN** one task is parked deep in its stack and another task runs until it exhausts its own stack
- **THEN** only the running task's limit triggers the trap, and a reboot then works

#### Scenario: Host import failure

- **WHEN** a host import fails internally during a call
- **THEN** the guest ends with a reported trap and no host frame is left on any parked stack

### Requirement: Memory bounds checked

Every kernel memory access SHALL be bounds-checked against the configured
guest memory size. The host SHALL NOT rely on reserving 4 GiB guard regions.
The guest memory size SHALL be fixed at boot and the memory SHALL NOT move
while the guest runs. [decision]

#### Scenario: Memory size on a phone

- **WHEN** the guest boots with `memoryMiB` 512 on an iPhone
- **THEN** the host reserves no more than that memory plus a fixed overhead recorded in the milestone record

### Requirement: Root filesystem from the bundled image

The host SHALL serve the guest root from the bundled, pinned Alpine erofs
image (read-only) with an overlay upper layer in memory, never from a
download at run time. [decision]

#### Scenario: Writes do not touch the image

- **WHEN** the guest writes `/etc/motd` and reboots
- **THEN** the bundled image file is unchanged and the new boot shows the original `/etc/motd`

### Requirement: Console and terminal sessions

The host SHALL expose the guest console and pty sessions started through the
guest agent (`spawn` with a pty), with input, output, resize and exit status.
The interface SHALL be the same on iOS and Android. [unverified]

#### Scenario: Interactive shell

- **WHEN** a session starts `/bin/sh -l` with a 80x24 pty and the app resizes it to 100x30
- **THEN** `stty size` prints `30 100`

### Requirement: Guest network only through Wisp

When the network is enabled, guest TCP connections SHALL go only through a
Wisp v1 connection to the configured server proxy, with the configured
credential. Guest DNS SHALL be resolved through the same proxy. There SHALL be
no direct socket backend. With no proxy, or a rejected credential, the guest
SHALL have no network. [decision]

#### Scenario: Hermetic boot

- **WHEN** the guest boots with no Wisp proxy configured and runs `wget -T 5 http://example.com`
- **THEN** the command fails and the host opens no network socket

#### Scenario: Through the proxy

- **WHEN** a Wisp test server is configured and the guest runs `wget` against a hostname it allows
- **THEN** the download succeeds, the test server receives the original hostname in the CONNECT, and the host performs no DNS lookup of that name

#### Scenario: Rejected credential

- **WHEN** the configured credential is wrong and the guest runs `wget -T 5` against an allowed hostname
- **THEN** the command fails, the host reports the rejection, and the host opens no connection other than the rejected handshake

### Requirement: Absent devices

The host SHALL report framebuffer, USB, input, camera, Bluetooth, sound and
shared-memory devices as absent, so the kernel boots without them. [decision]

#### Scenario: No framebuffer

- **WHEN** the guest lists `/dev/fb*`
- **THEN** no device is present and the boot log shows no driver error that stops the boot

### Requirement: Host process survives guest failures

A guest exit, panic, trap or host-device error SHALL NOT terminate the app
process. The host SHALL report the failure to the app and allow a reboot.
[decision]

#### Scenario: Abnormal exit

- **WHEN** the guest calls `poweroff -f`
- **THEN** the app stays running, the host reports the exit, and a reboot succeeds
