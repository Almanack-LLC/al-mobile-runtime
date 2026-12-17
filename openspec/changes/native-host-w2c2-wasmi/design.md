# Design

## Context

See proposal.md (Why) for the motivation. The facts this design relies on:

**The pinned kernel.** npm `unkernel@0.3.0-261208-e33fa0c`, built upstream
with clang 22.1.8. We do not rebuild it.
- `dist/unkernel.wasm` is 13,323,399 bytes, SHA-256
  `d22b3b9da315ac1ac3f4553eb3df3b9f3387d5ca4d62182189722f44e3f1085e`
  (checked from the locked package by Claude Code and Codex, 2026-12-17).
- About 15.8k functions; the code section is about 7.5 MB.
- Target features: mutable-globals, nontrapping-fptoint, bulk-memory,
  bulk-memory-opt, sign-ext, reference-types, multivalue,
  call-indirect-overlong. No SIMD, threads, exceptions or memory64.
- Memory is imported (`env.memory`). There is one funcref table with 8,827
  slots, 9 exports and a start section.

**The 84 imports.** Read from the binary:
- `env.memory`;
- 13 WASI calls;
- `wasm_switch_to`, `wasm_snapshot_point` and `wasm_dump_stacktrace`;
- device drivers: fb, virtio, console, serial, block, shm, net, usb, input,
  camera, bt, sound and vsock;
- `kw_host_jit_caps`, `kw_host_jit_compile` and `kw_host_jit_free`.

**What the pinned JS host does.** This is the TypeScript host (MIT), read
from `dist/_chunks/core.mjs` in the locked package.
- **`wasm_switch_to(prev, next, isNew, prevDead)`**
  - If the guest already has a result, it never returns.
  - Otherwise it parks `prev`, unless `prevDead` is set, in which case
    `prev`'s stack is dropped.
  - If `isNew` is set, it starts `ret_from_fork(prev, next)` on a fresh
    stack. Otherwise it resumes `next`, whose pending `wasm_switch_to`
    returns `prev`.
  - Switching to an unknown task is fatal.
- **`poll_oneoff`** returns at once if a subscription is ready. Otherwise it
  waits for one of three things: the earliest clock deadline, an I/O
  wakeup, or a change of the kernel's IRQ word (`watchIrqWord`). Then it
  writes the ready events.
- **`sched_yield`** yields to the event loop, then returns success.
- **`proc_exit`** records the exit and never returns.
- **`kw_host_jit_compile`** runs these steps in order:
  1. refuse with -1 if too many freed modules are still uncollected;
  2. validate the slot: an integer, `0 < slot < table length`, and either
     already saved or holding a function;
  3. validate the range: `0 < len <= 1 MiB`, inside memory;
  4. compile and instantiate the module;
  5. require the export `f`;
  6. run WARM, if set, with zero arguments;
  7. publish `f` into the slot, saving the original entry only the first
     time;
  8. return the cost hint.

  Any exception, including a trap during WARM, returns -1. `free` restores
  the saved original entry.
- **The guest network** is a slirp-style stack: gateway `10.0.2.2`, DNS
  `10.0.2.3`, guest `10.0.2.15`. Guest DNS is forwarded through the
  backend.

**kwemu at `e33fa0c`.** These facts are from `jitcore.zig` and `emit.zig`.
- Modules are emitted into a 32 KiB buffer.
- With only `AVAILABLE | MEM32`, modules import only `env.memory`, export
  `f(i64, i64, i64, i64) -> i64`, and hand generic operations back to kwemu.

## Goals / Non-Goals

**Goals:**
- One host crate for iOS arm64, Android arm64 and macOS arm64, with the same
  code paths. Only stacks, I/O and packaging are per platform.
- Go/no-go gates in order (tasks.md), each failing fast and cheaply.
- Byte-for-byte differential tests against the Node/V8 host on the desktop.

**Non-Goals:**
- Matching V8's JIT speed for guest programs on Android.
- Supporting every device class unkernel offers.
- Hot reload, snapshots and SMP.

## Decisions

### D1. Kernel translation: w2c2, with wasm2c as a separate fallback

`unkernel.wasm` is translated to C at build time and compiled with the
platform clang.
- **Why w2c2.** It is MIT licensed and the fastest translator in the
  wasm.fyi benchmark suite on an Apple M4 Max (geometric mean 0.88× the time
  of V8 TurboFan; wasm2c 1.04×). It can split its output across files.
- **Gate G1.** G1 proves the translation with a linked smoke test, not a
  symbol diff:
  - the start function runs;
  - the imported memory ABI works: a host write at an offset is seen by
    generated code, and the other way round;
  - a `call_indirect` with the wrong type traps;
  - the overlong `call_indirect` encoding and multivalue are handled.
  The test runs with the translator's runtime checks on.
- **wasm2c fallback.** If w2c2 fails G1, we switch to WABT wasm2c. That is
  a separate runtime adapter (memory, table entries, traps), not a naming
  shim: wasm2c has its own ABI for each of these.

Alternatives:
- **WAMR AOT.**
  - It loads `.aot` code into anonymous memory and calls
    `mprotect(PROT_EXEC)` (`aot_loader.c`). iOS refuses that.
  - Running from a signed segment (XIP) would need loader work that no one
    has verified on an iPhone.
  - It cannot share one memory and table between AOT and interpreted
    modules.
  - Checked by agy and Codex, 2026-12-17.
- **Wasmtime with Cranelift.** Its docs say precompiled modules need
  executable pages created at run time; static linking is unsupported.
- **Interpreting the whole kernel** (wasmi, Pulley, WAMR, V8 DrumBrake): 9
  to 16 times the time of TurboFan in the same suite.
- **WKWebView on iOS 27.** It needs JSPI from the WebContent process, comes
  with jetsam limits, and is not a design shared with Android.

### D2. Host language: Rust and C, with a strict boundary

The host is a Rust crate (`ext/unkernel-native`) with a C layer.
- **Who does what.** The C layer owns everything that switches stacks or
  ends a guest. Rust owns devices, the interpreter and the app API.
- **The boundary rule.** No frame may be discarded by a stack switch or a
  trap while Rust is on the stack.
  - Each import is a C function. It calls Rust through `extern "C"` and gets
    back a status code.
  - Every Rust entry point runs inside `catch_unwind`. A panic becomes an
    error status, never an unwind across the boundary.
  - If the status asks for a trap or a guest exit, the C function does the
    terminal transfer after Rust has returned.
- **Consequence.** Rust frames never sit on a suspended fiber, and a
  discarded fiber holds only generated frames and C import frames. Those
  own no resources and run no destructors.

### D3. Task switching: one kernel thread, fibers only for `wasm_switch_to`

The kernel runs on one dedicated host thread. Only `wasm_switch_to` switches
stacks. The other suspending JS imports become ordinary calls, because the
native host has no event loop to give way to.

**`wasm_switch_to(prev, next, isNew, prevDead)`** is a C import:
1. If the guest is ending, transfer to the root context; the call never
   returns.
2. Unless `prevDead` is set, park `prev`'s fiber under its task ID.
3. If `isNew` is set, create a fiber for `next` that calls
   `ret_from_fork(prev, next)`. If that call ever returns, the guest fails
   with "task returned from ret_from_fork".
4. Otherwise, look up `next`'s parked fiber. An unknown task fails the
   guest. Resume it so that its own `wasm_switch_to` returns `prev`.
5. When `prevDead` is set, its stack is never resumed. A dead stack cannot
   free itself, because it is running at the moment of the switch. It is
   put on a pending-free list instead. That list is drained by whichever
   fiber runs next, and by the root context, before it does anything else.

**The other imports:**
- **`poll_oneoff`** checks the subscriptions. If none is ready, it blocks the
  kernel thread on a condition variable. The wait ends at:
  - the earliest clock deadline (a timer works with no I/O at all);
  - an I/O completion posted by another thread;
  - a host request (an app API call, an interrupt raised for a device).
  It then writes the ready events and returns. Blocking the kernel thread is
  safe, because no other guest work can run while the kernel is idle.
- **`sched_yield`** drains the host completion queues and returns success.
  It does not switch fibers.
- **`proc_exit`** records the exit code and transfers to the root context.
  It never returns.

**Fibers:**
- Each stack is mapped memory with a `PROT_NONE` guard page below it, which
  iOS allows.
- The switch is a small aarch64 routine that saves the callee-saved
  registers, `sp`, `fp` and `lr`, or `corosensei` if it builds for both
  mobile targets (decided in task 3.1).
- Stack size is set from G2 measurements.

### D4. Traps and stack exhaustion

A trap has three possible sources:
- a check in the generated code (bounds, `unreachable`, an indirect-call
  type, integer division);
- an error status from a Rust import;
- stack exhaustion.

In every case the C layer records the reason and transfers to the root
context on the kernel thread. It never unwinds.

**Stack exhaustion is detected before the guard page.** The generated code
checks call depth, or the stack pointer against the fiber's limit, at
function entry, and traps through the normal path while the stack is still
healthy.
- wasm2c has this as `WASM_RT_STACK_DEPTH_COUNT`. For w2c2, G1 confirms an
  equivalent or adds one.
- The guard page is only a last resort. A fault there is a host bug: the
  process aborts with a crash report and is not treated as a guest trap.

After a trap, the root context releases all fibers of that guest. A new
boot builds fresh state. G1 confirms that the generated C keeps no static
mutable state that would need resetting.

### D5. Guest memory: one owner, raw pointers, no Rust references

**One owner.** A `GuestMemory` value in the host owns the guest memory for
one boot.
- It allocates the memory with `mmap`, at a fixed size and with fixed
  alignment.
- The memory never grows or moves (unkernel does not grow its memory).
- `GuestMemory` outlives every user of the memory: the generated kernel,
  every interpreter engine generation and every trampoline.

**C access.** The generated C receives the base pointer and size through
the translator's memory struct. All access from C goes through that raw
pointer.

**Bounds checks.** Every access is bounds-checked, either by the
translator's runtime checks or by its explicit-bounds mode. No 4 GiB guard
regions are reserved. G2 measures the cost of the checks.

**The interpreter.** To give wasmi access to the same bytes, we need an API
that wraps an external buffer. The only one we know of is
`Memory::new_static(&'static mut [u8])`.
- That creates a long-lived Rust `&mut` while C also writes through a raw
  pointer, and its soundness under Rust's aliasing rules is not settled.
- This is risk R17. Task 9.2 resolves it in this order:
  1. use a raw-pointer memory API in wasmi, if one exists or the wasmi
     maintainers accept one;
  2. otherwise, a small vendored patch that adds a raw-pointer-backed
     memory;
  3. only as a last resort, `new_static` with a written safety argument
     reviewed by another agent.
- `&mut` access never overlaps in time:
  - interpreted code runs only inside a trampoline call on the kernel
    thread;
  - an interpreted module can call nothing (it imports only memory), so it
    never suspends and is never on a parked fiber.

### D6. kwemu modules: transaction, trampolines, bounded reclamation

**Capabilities.** With `interp`, `kw_host_jit_caps` returns
`AVAILABLE | MEM32`.

**Compile.** `kw_host_jit_compile(ptr, len, slot, flags)` follows the JS
host's order, and any failure returns -1 with the table unchanged:
1. Refuse if reclamation is behind (see below).
2. Validate the slot exactly as the JS host does.
3. Validate the range: `0 < len <= 1 MiB`, inside guest memory.
4. Copy the bytes. Parse and validate them. Reject any import other than
   `env.memory`, and require the export `f` with the expected type.
5. Instantiate in the current engine generation.
6. If WARM is set, call `f(0, 0, 0, 0)`. A trap here returns -1, like the JS
   host; writes made before it stay.
7. Bind `f` to a free trampoline and publish it into `slot`. Save the
   original entry only if the slot has none saved, so that replacing a
   module keeps the true original.
8. Return the cost hint, using the JS host's thresholds.

**Free.** `kw_host_jit_free(slot)` restores the saved original entry at
once and releases the trampoline. The instance is reclaimed later. A free
of a slot with nothing saved is logged and ignored, as in the JS host.

**Traps.** A trap during a later call through the slot is a kernel trap
(D4). It is not a compile failure.

**Trampolines.** A fixed pool of N static C functions,
`tramp_k(a, b, c, d)`, each calls `dispatch(k, ...)`.
- They are compiled code, so they work on iOS.
- When the pool is exhausted, compile returns -1.
- Each dispatch increments a counter, which the device acceptance check
  reads.

**Reclamation.** It is bounded by generations.
- A wasmi `Store` does not free instances, and wasmi 2.x keeps translated
  functions in an append-only engine code map. So we rebuild the whole
  `Engine` plus `Store`, not just the `Store`.
- When freed instances pass a threshold, the next compile call:
  1. builds a new engine generation;
  2. re-wraps the same `GuestMemory`;
  3. re-instantiates the modules still installed, from cached bytes;
  4. re-binds their trampolines;
  5. drops the old generation.
- This happens at a quiescent point: compile is called from kernel code,
  and no interpreted frame can be active (D5).
- If a rebuild fails or would exceed the memory bound, compile refuses with
  -1, like the JS host's retained-module limit, and kwemu keeps
  interpreting.
- Tests check that the buffer identity is the same across rebuilds, that
  live slots keep working through a rebuild, and that memory stays under a
  bound fixed before the test, across several rebuilds.

**Not supported.** Calls back into the kernel (the `TABLE` capability) are
not supported in N1.

### D7. Downloaded modules

**Isolation.** Each downloaded module gets its own engine and store and its
own memory. Modules run on a worker thread, not the kernel thread, so they
never stall the guest. Same wasmi version as D6.

**Limits.** Every limit is set by the host and enforced:
- input size: 16 MiB by default;
- memory and table sizes, and the number of instances and tables, through
  store limits;
- call depth, through the engine config;
- fuel per call;
- a wall-clock deadline per call, checked when fuel runs out and at each
  host call.

**Host functions.**
- A module may import only granted host functions.
- Granted functions must do bounded, non-blocking work, because fuel cannot
  interrupt a host function. Each one documents its bound and has a test
  that holds it to that bound.
- Validation runs before instantiation, under the input size limit.

Where downloaded bytes come from, and whether App Store rules allow running
them, is out of scope for N1 (owner item O6).

### D8. Devices

Device behavior is ported from the pinned TypeScript host (MIT) by reading
its source at `e33fa0c`, and checked against Node with differential tests.

| Device | Native implementation |
|---|---|
| console / serial | byte queues to the app API |
| block | bundled `alpine.erofs`, read-only through `pread`; the overlay as in the JS host (in memory, discarded on reboot) |
| vsock | the guest agent protocol for `spawn`/`exec`, ptys, resize and exit status |
| net | virtio-net frames into a userspace TCP/IP stack (`smoltcp`) with the JS host's addresses (gateway `10.0.2.2`, DNS `10.0.2.3`, guest `10.0.2.15`). Guest TCP streams and DNS are forwarded through Wisp v1 to the configured proxy, as the JS host's `wispBackend` does. Credentials follow M3 (`Authorization: Bearer`). A rejected credential stops the network, with no retry through any other path. No proxy means no network |
| clock, random, WASI fd calls | OS calls; only the fds the JS host exposes |
| fb, usb, input, camera, bt, sound, shm | report absent |

There is no direct-socket backend (AGENTS.md).

### D9. Threads and app API

**Threads.**
- The kernel thread runs the kernel and the kwemu modules.
- A worker thread runs downloaded modules.
- I/O threads run the network and the app API queues.
- All traffic between threads goes through queues plus the wakeup of D3.

**App API.** A C ABI usable from Swift, from Kotlin through JNI and from an
nshm extension: `boot`, `spawn`, `write`, `resize`, `read` events,
`poweroff` and `set_jit`.

### D10. No executable memory, enforced

**In the build.**
- All memory mapping in the host goes through one platform function, which
  refuses `PROT_EXEC` and `MAP_JIT`.
- A build check lists the imported symbols of the final iOS and Android
  binaries. It fails if anything outside that platform function imports
  `mprotect`, `mmap` with an executable flag, `pthread_jit_write_protect_np`
  or `vm_protect`, unless the use is audited and listed.
- On iOS, `codesign -d --entitlements` must show neither
  `dynamic-codesigning` nor any JIT entitlement.

**At run time.** Test builds wrap `mmap` and `mprotect`: `-Wl,--wrap` on
Android, and the platform function plus a dyld interpose on iOS. They log
and fail on any executable request during boot, live kwemu dispatch and a
downloaded-module run. The executable-region list is also sampled before
and after each of those phases.

### D11. Build and tests

**Build.**
- `build.rs` checks the kernel's SHA-256, runs the pinned w2c2 into
  `OUT_DIR` and compiles the split C with the `cc` crate.
- Generated C is never committed.

**Packaging.**
- **iOS:** an XCFramework in a minimal SwiftUI test app.
- **Android:** an arm64 executable over `adb shell`, plus a minimal APK.
- **macOS:** a CLI for the M1 checks and the differential suites.

## Risks / Trade-offs

- [w2c2 cannot translate this binary, or the C takes too long to build] →
  G1 on the desktop first. Fall back to the wasm2c adapter (D1).
- [The binary grows] → Record its size in G1, G3 and G4. It is still far
  smaller than `libnode.so` (87 MB).
- [The TS host has behavior we miss] → Port from its source. Run
  differential tests against Node per device.
- [Stack exhaustion] → An explicit depth or stack-pointer check (D4). The
  guard page is only a last resort.
- [Bounds checks cost speed] → Measure in G2. Guard regions are not an
  option on iOS.
- [The `interp` path is slower than `off`] → `off` stays the default. G5
  decides per platform.
- [Shared-memory soundness, wasmi reclamation] → D5 and D6, risk R17, and
  the tests in 9.2.
- [Android loses V8's JIT speed-up of 1.6 to 2.3×] → Measured in G4 against
  the Node host on the same device. The Android app keeps Node through N1
  and until a later migration change.
- [GPL, App Store] → Owner items O5 (licenses) and O6 (App Store 2.5.2).

## Migration Plan

Nothing is migrated in N1.
- The Android app keeps its Node host through N1, and until a later change
  moves it to the native host. That change modifies `node-host`,
  `guest-lifecycle` and `local-bridge`.
- Rollback is not needed: the Node path is untouched.

## Open Questions

- The trampoline pool size N, the generation-rebuild threshold and the
  memory bound for reclamation. All three are set from G5 data before the
  long-run test.
