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

- **GIVEN** a release-signed build installed on an iPhone with no debugger attached
- **WHEN** the guest boots
- **THEN** the kernel runs and no page is mapped executable after launch

#### Scenario: Pinned kernel changes

- **WHEN** the pinned `unkernel.wasm` hash does not match the vendored file at build time
- **THEN** the build fails before generating C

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

Every kernel task that suspends SHALL keep its own native stack, and the host
SHALL resume it exactly where it suspended. This applies to `wasm_switch_to`,
`poll_oneoff`, `sched_yield` and `proc_exit`. Any number of tasks MAY be
suspended at the same time. [decision]

#### Scenario: Many processes

- **WHEN** the guest runs `for i in $(seq 1 200); do sh -c 'true' & done; wait`
- **THEN** every child exits, the shell returns and no host stack is leaked afterwards

#### Scenario: Dead task

- **WHEN** a switch marks the previous task as dead
- **THEN** its stack is released and never resumed

### Requirement: Kernel traps are contained

A wasm trap in the kernel (out-of-bounds access, unreachable, invalid indirect
call, stack exhaustion) SHALL end the guest with a reported error. It SHALL
NOT crash the app, corrupt another task's stack, or unwind across a
foreign-function boundary. The app SHALL then be able to boot a new guest in
the same process. [unverified]

#### Scenario: Guest panic then reboot

- **WHEN** the guest runs `echo c > /proc/sysrq-trigger`
- **THEN** the host reports the guest as exited with kind `panic`, and a new boot in the same process passes the M1 checks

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
Wisp v1 connection to the configured server proxy. The host SHALL have no
direct socket backend for the guest. When no proxy is configured, the guest
SHALL have no network. [decision]

#### Scenario: Hermetic boot

- **WHEN** the guest boots with no Wisp proxy configured and runs `wget -T 5 http://example.com`
- **THEN** the command fails and the host opens no network socket

#### Scenario: Through the proxy

- **WHEN** a Wisp test server is configured and the guest runs `wget` against an address it allows
- **THEN** the download succeeds and the test server logs the stream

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
