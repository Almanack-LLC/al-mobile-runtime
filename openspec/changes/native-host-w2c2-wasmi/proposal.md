# Proposal

## Why

unkernel runs today inside an embedded Node.js (nodejs-mobile, `libnode.so`
87 MB uncompressed). That host cannot work on iOS: third-party apps get no
JIT, so V8 runs jitless there with no native WebAssembly, and a wasm
interpreter would run the whole kernel slowly: in the wasm.fyi benchmark
suite on an Apple M4 Max, the fastest interpreters take 9 to 16 times the
time of V8 TurboFan. The owner wants one host for iOS and
Android without Node (direction given 2026-12-17). The kernel must
run as native code, and any wasm obtained at run time (kwemu's JIT modules,
downloaded wasm) must run in an interpreter.

`unkernel.wasm` is fixed at build time, so it can be translated to C with
w2c2, compiled with the platform toolchain and signed with the app. Signed
native code is allowed on iOS. Code fetched or generated at run time is not
native code, so it goes to wasmi, a pure-Rust interpreter that needs no
executable memory. Before settling on this route we checked WAMR and
Wasmtime against the requirement. Neither has a ready way to run a prebuilt
module from signed code on iOS, and neither can share one linear memory and
table between AOT code and interpreted code (see design.md, Alternatives).

## What Changes

This is a proof of concept with go/no-go gates. It adds a new path and does
not replace the Android Node host until the gates pass.

- **New native host** (`ext/unkernel-native`, Rust with a small C/asm layer):
  - links `unkernel.wasm` translated to C by a pinned w2c2;
  - implements the 84 imports natively in place of unkernel's TypeScript host;
  - runs on iOS arm64, Android arm64 and macOS arm64 (the desktop test target).
- **JSPI replaced by fibers.** `wasm_switch_to` switches native stacks, so
  each parked kernel task keeps its own stack and stack limit. `poll_oneoff`
  blocks the kernel thread until a deadline, I/O or a host wakeup;
  `sched_yield` and `proc_exit` need no stack switch.
- **Devices.** It provides console/serial, block (the pinned Alpine erofs
  image plus an overlay), entropy, clocks, `poll_oneoff`, vsock (guest agent:
  `spawn`/`exec` and pty sessions) and network. The network goes through
  Wisp to the server proxy only; `directBackend()` has no native equivalent
  and is not added.
- **Unused devices are stubbed** so the kernel sees them as absent:
  framebuffer, USB, input, camera, Bluetooth, sound and shm.
- **wasmi interpreter** in the same host, behind one executor interface:
  - **kwemu JIT backend**:
    - it is optional and off by default. With it off, `kw_host_jit_caps`
      returns 0 and kwemu's own interpreter (native code inside the kernel)
      runs guest code;
    - with it on, the host reports `AVAILABLE | MEM32` only. Modules then
      import just the kernel memory, and run in wasmi on that same memory
      through a one-way trampoline in the kernel's function table;
    - it stays off by default unless paired measurements show it is faster.
  - **Downloaded wasm**: separate wasmi instances with their own memory and
    only the host functions granted to them.
- **Desktop harness** (`unkernel-native` CLI on macOS) that boots the pinned
  Alpine. It is used for differential tests against the Node/V8 host.
- **Docs**, updated in this change:
  - `docs/architecture.md`: section 11 (iOS), a new milestone row
    N1, new risks in section 13, and the w2c2 and wasmi pins in section 8;
  - `AGENTS.md`: the "iOS is out of scope" line.

Milestone: **N1 (native host, iOS first, then Android)**, a new row in
`docs/architecture.md` section 12. It runs alongside M3 to M5 and does not
block them. The owner set the order on 2026-12-17: iOS first, then
Android arm64. N1 is measurement-only, with no pass thresholds: the first
goal is to get it running. The Android app keeps the Node host through N1;
switching it over is a later change.

Out of scope:
- integrating the host into the NSH app UI on Android or iOS (a later change,
  once the gates pass; NSH's iOS support has not been checked);
- removing nodejs-mobile from the Android app;
- App Store submission and guideline 2.5.2 review (owner item O6), and GPL
  distribution (owner item O5);
- a JIT backend for kwemu modules on Android (Cranelift or Winch, arm64 only);
- a dedicated interpreter for kwemu's output;
- SMP (`unkernel.kernel.smp.kwpatch`) and snapshots (`wasm_snapshot_point`
  is a no-op);
- armeabi-v7a. The reference StarView keeps the Node host.

## Capabilities

### New Capabilities
- `native-kernel-host`: running `unkernel.wasm` as signed native code
  (w2c2), with the native implementation of its imports, fiber task
  switching, trap handling, devices and the guest network through Wisp.
- `wasm-interpreter`: executing wasm obtained at run time with wasmi. This
  covers kwemu JIT modules on the kernel memory (the `kw_host_jit_*`
  protocol) and isolated downloaded modules, on iOS and Android.

### Modified Capabilities
None. `node-host`, `local-bridge`, `guest-lifecycle` and `terminal` describe
the Android Node path, which this change leaves unchanged.

## Impact

- **New code:** `ext/unkernel-native/` (crate, C glue, fiber assembly for
  aarch64), a build script that runs w2c2 on the pinned `unkernel.wasm`, and
  a desktop CLI. Generated C is built, never committed (AGENTS.md: no large
  artifacts).
- **New dependencies:** w2c2 (MIT, pinned commit) and wasmi (MIT/Apache-2.0,
  pinned version).
- **Toolchains:** Xcode with an Apple developer account for the signed iOS
  device build; NDK for Android arm64.
- **Devices:** an iPhone and an arm64 Android device. The StarView
  (armeabi-v7a) cannot run the arm64 build.
- **Licenses:** the GPL-2.0 kernel becomes part of the app binary instead of
  a data file loaded by Node. This makes owner item O5 more pressing.
- **Docs:** `docs/architecture.md` sections 8, 11, 12 and 13, and `AGENTS.md`.
