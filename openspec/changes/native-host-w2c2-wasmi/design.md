# Design

## Context

See proposal.md (Why) for the motivation. The facts this design relies on:

**The pinned kernel.** It is npm `unkernel@0.3.0-261208-e33fa0c`, built
upstream with clang 22.1.8; we do not rebuild it.
- Size: 13,323,399 bytes, about 15.8k functions, code section about 7.5 MB.
- Target features: mutable-globals, nontrapping-fptoint, bulk-memory,
  bulk-memory-opt, sign-ext, reference-types, multivalue,
  call-indirect-overlong. No SIMD, threads, exceptions or memory64.
- Memory is imported (`env.memory`). There is one funcref table with 8,827
  slots and 9 exports.

**The 84 imports.** Read from the binary:
- `env.memory`;
- 13 WASI calls (clock, random, fd and path calls, `poll_oneoff`,
  `sched_yield`, `proc_exit`);
- `wasm_switch_to`, `wasm_snapshot_point` and `wasm_dump_stacktrace`;
- device drivers: fb, virtio, console, serial, block, shm, net, usb,
  input, camera, bt, sound and vsock;
- the kwemu JIT protocol: `kw_host_jit_caps`, `kw_host_jit_compile` and
  `kw_host_jit_free`.

**The JS host we replace.** unkernel's TypeScript host (MIT,
`dist/_chunks/core.mjs`, about 1.1 MB built) suspends on these imports
with JSPI: `wasm_switch_to`, `poll_oneoff`, `sched_yield`, `proc_exit` and
`wasm_snapshot_point`. It enters the kernel through
`promising(ret_from_fork)` and `promising(_start / kw_resume)`. It also
carries the behavior we must reproduce:
- the block devices (erofs image plus overlay);
- the vsock guest agent behind `spawn`/`exec` and pty sessions;
- the virtio-net path behind `wispBackend`.

**The kwemu JIT protocol.** At `e33fa0c` (`src/emu/jitcore.zig`,
`src/a64/jit/emit.zig`):
- kwemu emits modules into a 32 KiB buffer;
- the host returns a cost hint of 0, 1 or 2, or -1 on failure;
- with only `AVAILABLE | MEM32` reported, modules import only `env.memory`
  and export `f(i64, i64, i64, i64) -> i64`. Generic operations hand control
  back to kwemu instead of calling through the table (Codex, checked in
  source).

## Goals / Non-Goals

**Goals:**
- One host crate for iOS arm64, Android arm64 and macOS arm64, with the
  same code paths. The platform only selects stacks, I/O and packaging.
- Go/no-go gates in order (tasks.md). Each one fails fast and cheaply.
- Byte-for-byte differential tests against the Node/V8 host on the
  desktop.

**Non-Goals:**
- Matching V8's JIT speed for guest programs on Android.
- Supporting every device class unkernel offers.
- Hot reload, snapshots, SMP.

## Decisions

### D1. Kernel translation: w2c2, with wasm2c as the fallback

`unkernel.wasm` is translated to C at build time and compiled with the
platform clang.
- w2c2 is the first choice: MIT licensed and the fastest on wasm.fyi
  (0.88× TurboFan time; wasm2c 1.04×). It can split output across files, so
  the 7.5 MB code section compiles in parallel.
- Gate G1 checks that w2c2 handles this binary: reference types, the
  overlong `call_indirect` encoding, imported memory, multivalue and the
  start function.
- If w2c2 fails G1, we switch to WABT wasm2c, which supports reference types
  and has a documented C ABI. Only the build step and a thin naming shim
  change.

Alternatives:
- **WAMR AOT.**
  - `.aot` files are loaded by copying code into anonymous memory and calling
    `mprotect(PROT_EXEC)` (`aot_loader.c`). iOS refuses that.
  - Running from a signed segment would need XIP plus loader changes that no
    one has verified on an iPhone.
  - WAMR also cannot share one memory and table between AOT modules and
    interpreted modules: loads across the two formats are rejected.
  - Checked by agy and Codex on 2026-12-17.
- **Wasmtime with Cranelift.** Its docs say precompiled modules need
  executable pages created at run time. Static linking is unsupported.
- **Interpreting the whole kernel** (wasmi, Pulley, WAMR, V8 DrumBrake):
  9 to 16 times slower than TurboFan, or worse.
- **WKWebView on iOS 27.** It needs JSPI from the WebContent process and
  brings jetsam limits. It is also not a shared design with Android.

### D2. Host language: Rust, with a thin C layer

The host is a Rust crate (`ext/unkernel-native`):
- wasmi is Rust, and the existing nshm extension (`ext/node-host`) is Rust.
- The generated C calls imports through C symbols. A small generated C file
  forwards each one to an `extern "C"` Rust function.
- Every Rust entry point catches panics and turns them into a kernel trap
  (D4). No panic or C trap unwinds across the FFI boundary.

### D3. Task switching: one kernel thread, one fiber per kernel task

The kernel runs on one dedicated host thread. Each JSPI entry point becomes a
fiber with its own stack:
- `_start`, `kw_resume` and each `ret_from_fork` run on their own fibers.
- `wasm_switch_to(prev, next, isNew, prevDead)`:
  1. creates a fiber for `next` when `isNew` is set;
  2. switches to `next`;
  3. after the switch, frees `prev`'s stack if `prevDead` is set.
- The blocking imports suspend the current fiber into the kernel thread's
  loop: `poll_oneoff` waits on a condition variable that the I/O side
  signals; `sched_yield` returns at once. `proc_exit` ends the guest.
- Stacks are allocated memory, each with a `PROT_NONE` guard page below it,
  which iOS allows. The default stack size is set in G2 from the measured
  maximum depth, with margin.
- The switch is a small aarch64 assembly routine that saves the
  callee-saved registers, `sp`, `fp` and `lr`. We may use `corosensei`
  instead if it supports both `aarch64-apple-ios` and
  `aarch64-linux-android`; it is decided in task 2.1.

Running the kernel on a dedicated thread means blocking in `poll_oneoff`
never blocks the UI.

### D4. Traps

w2c2 reports traps through a host function. A trap:
1. records the reason;
2. switches to the kernel thread's root context, never unwinding through
   generated frames;
3. reports the guest as exited (`trap`, or `panic` when the kernel itself
   panicked).

All fibers of that guest are then released together. A later boot builds
fresh state, so nothing from the trapped guest is reused.

Generated code keeps globals in a per-instance struct, which allows a reboot
in the same process. G1 checks that the generated C has no static mutable
state. If it has some, a reboot must reset it.

### D5. Memory

The host allocates guest memory once per boot. It is fixed-size, aligned,
and never grown or moved (unkernel does not grow its memory).
- Bounds checks are explicit: w2c2's runtime checks are on, or wasm2c's
  explicit bounds mode. We do not reserve 4 GiB guard regions, because iOS
  address space is limited.
- G2 measures the overhead of the checks.
- With the `interp` JIT backend, wasmi wraps the same buffer through
  `Memory::new_static`. Both sides then see one buffer at the same wasm32
  offsets.
- The buffer outlives every wasmi `Store` that refers to it, and kernel
  code and interpreted code never run at the same time: both run on the
  kernel thread.

### D6. kwemu modules: one-way trampoline

With `interp`, `kw_host_jit_caps` returns `AVAILABLE | MEM32`.
`kw_host_jit_compile(ptr, len, slot, flags)` runs these steps:
1. Copy the module bytes out of kernel memory.
2. Parse and validate the module. Reject it if it imports anything other
   than `env.memory`, or does not export `f` with the expected type.
3. Instantiate it in the current wasmi `Store`.
4. Bind the module to a free trampoline and write that trampoline into the
   kernel table's `slot`, keeping the slot's original entry for `free`.
5. If `WARM` is set, call it once with zero arguments.
6. Return the cost hint, from compile time per KiB, with the same
   thresholds the JS host uses.

The trampolines are a fixed pool of N static C functions,
`tramp_k(a, b, c, d)`, each calling `dispatch(k, a, b, c, d)` into Rust:
- They are compiled code, so they work on iOS.
- When no trampoline is free, compile returns -1 and kwemu keeps
  interpreting.
- N is sized in G5 from the peak number of live modules.
- If the generated table entries carry a context pointer (wasm2c does), one
  trampoline can take the place of the pool.

Reclamation:
- A wasmi `Store` does not free instances.
- The host therefore counts freed instances and rebuilds a fresh `Store`
  when they pass a threshold. It re-wraps the same memory and
  re-instantiates the modules still installed, from cached bytes.
- That rebuild runs between kernel calls, on the kernel thread.

Calls from interpreted modules back into the kernel (the `TABLE` capability)
are not supported. A later change adds them only if measurements show
hand-backs dominate.

### D7. Downloaded modules

Downloaded modules use the same wasmi version as the JIT backend:
- Each module gets its own `Store` and its own memory.
- The host API grants a named set of host functions per load.
- wasmi fuel bounds run time; store limits bound memory and table size.
- Module bytes come from the app. Where they come from, and whether
  App Store rules allow them, is the app's concern (proposal: out of scope).

### D8. Devices

Device behavior is ported from the pinned TypeScript host, which is MIT, by
reading the source at `e33fa0c`. Differential tests check each port against
Node.

| Device | Native implementation |
|---|---|
| console / serial | byte queues to the app API |
| block | bundled `alpine.erofs`, opened read-only with `pread`; the overlay as in the JS host (in memory, discarded on reboot) |
| vsock | the guest agent protocol for `spawn`/`exec`, ptys, resize and exit status |
| net | virtio-net frames into a userspace TCP/IP stack (`smoltcp`); each guest TCP stream maps to a Wisp v1 stream over a WebSocket to the configured proxy; no proxy means no network |
| clock, random, WASI fd calls | OS calls; only the fds the JS host exposes |
| fb, usb, input, camera, bt, sound, shm | report absent |

Wisp authentication follows the M3 design (`openspec/changes/m3-network`).
There is no direct-socket backend (AGENTS.md).

### D9. Threads and app API

- **Threads.** The kernel thread runs the kernel and the interpreter. I/O
  threads handle the network and the app API queues. All cross-thread
  traffic goes through queues plus a wakeup of `poll_oneoff`.
- **App API.** It is a C ABI usable from Swift, from Kotlin through JNI and
  from an nshm extension: `boot`, `spawn`, `write`, `resize`, `read` events,
  `poweroff` and `set_jit`.

### D10. Build and tests

- **Build.** `build.rs` checks the SHA-256 of the vendored
  `unkernel.wasm`, runs the pinned w2c2 into `OUT_DIR`, and compiles the
  split C files with the `cc` crate. Generated C is never committed.
- **iOS.** The crate builds as a static library inside an XCFramework,
  linked into a minimal test app (SwiftUI, one text console). NSH
  integration is a later change.
- **Android.** The crate builds as an arm64 executable, run over `adb shell`
  like the section 15.2 check, plus a minimal APK for the in-app check.
- **Desktop.** A macOS CLI runs the M1 checks and the differential suites:
  - the guest command list, against Node 24;
  - captured kwemu modules, against V8.

## Risks / Trade-offs

- [w2c2 cannot translate this binary, or the C takes too long to build] →
  G1 on the desktop first. Fall back to wasm2c. Split output and cache
  objects by hash.
- [Binary size: 7.5 MB of wasm code becomes a larger native text segment] →
  Record the size in G1, G3 and G4. It is still far smaller than `libnode.so`
  (87 MB).
- [Hidden behavior in the TS host (timers, backpressure, agent protocol)] →
  Differential tests against Node for each device. Port from source, not
  from guesswork.
- [Fiber stack depth; the kernel's deep call chains overflow small stacks] →
  Guard pages turn an overflow into a reported trap. Size the stacks from G2
  measurements.
- [Bounds checks cost speed] → Measure in G2. Guard regions are not an option
  on iOS.
- [The interpreter path is slower than `off`] → `off` stays the default. G5
  decides per platform from paired runs.
- [wasmi instance reclamation; long runs leak] → `Store` rebuild (D6) and
  the 30-minute leak scenario in the spec.
- [Android loses V8's JIT speed-up of 1.6 to 2.3×] → Measured in G4 against
  the Node host on the same device. The switch-over is a later change, and a
  JIT backend for arm64 is out of scope here.
- [GPL: the kernel is linked into the app binary] → Owner item O5, before any
  external distribution.
- [App Store: an app that runs downloaded code (guideline 2.5.2)] → Out of
  scope for N1. It is recorded as a new owner item.

## Migration Plan

Nothing is migrated in N1:
- The Android app keeps its Node host, and M3 to M5 continue on it.
- If the gates pass, a later change moves the app onto the native host.
  That change modifies `node-host`, `guest-lifecycle` and `local-bridge`.
- Rollback is not needed, because the Node path is untouched.

## Open Questions

- **The size N of the trampoline pool and the `Store` rebuild threshold.**
  Both are set from G5 data.
