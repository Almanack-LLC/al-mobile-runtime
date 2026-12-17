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
- The slots are kwemu's own stub functions. A stub returns "handed back at
  op 0", so "a slot whose code is not installed is harmless". The table
  never grows.
- A module may hold a region of several blocks, with helpers and mutable
  globals.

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
- **Boot assets.** w2c2 skips custom sections, but the kernel carries its
  boot data in them, and the JS host reads them with
  `WebAssembly.Module.customSections` (`bundledBoot` in the pinned
  `unkernel/dist/_chunks/core.mjs`). G1 found this gap.
  - `build.rs` extracts `unkernel.initrd` and `unkernel.cmdline` from the
    hash-verified `unkernel.wasm` and embeds them as read-only data.
  - The boot keeps the JS host's override rules: a caller's initrd
    replaces the bundled one; a caller's command line wins, then the
    bundled command line (only while the bundled initrd is in use), then
    the JS host's defaults.
  - `unkernel.datadisk` is the template for the CLI's optional `--data`
    path. It is carried forward when that path is in scope, not in N1.
  - `unkernel.kernel.smp.kwpatch` is for SMP, outside N1's single-core
    boot.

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
3. If `isNew` is set, first drop any stale parked fiber for `next`, as the
   JS host does (`dropStack(resumers, next)`). Then create a fiber for
   `next` that calls `ret_from_fork(prev, next)`. If that call ever returns,
   the guest fails with "task returned from ret_from_fork".
4. Otherwise, look up `next`'s parked fiber. An unknown task fails the
   guest. Resume it so that its own `wasm_switch_to` returns `prev`.
5. When `prevDead` is set, its stack is never resumed. A dead stack cannot
   free itself, because it is running at the moment of the switch. It is
   put on a pending-free list instead. That list is drained by whichever
   fiber runs next, and by the root context, before it does anything else.

**`wasm_stack_drop(task)`** frees `task`'s parked fiber, if it has one, as
the JS host's `dropStack` does. It is part of the JS host's ABI for kernels
that import it; the pinned kernel (section 8) does not import it, so the
host provides it for later kernels. Such a kernel calls it for a task whose
stack will never be resumed. A parked fiber is not running, so it is freed
at once. (Found while implementing task 3.2.)

**Where guest code runs.** All guest code runs on fibers, the kernel's
`_start` included (the boot fiber). The kernel thread's own stack is the
root context: it starts the boot fiber and never runs guest code. A guest
ends (trap, exit, fatal error) by switching to the root fiber, not by a
`longjmp` across stacks; the root then frees every fiber. A guarded call
made on a fiber (for example a WARM call) still traps back to itself on
the same stack first.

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

**Stack exhaustion is detected before the guard page.** At function entry,
the generated code compares the stack pointer with a limit for the current
fiber, and traps through the normal path while the stack is still healthy.
- **How the check is emitted (G1).** Upstream w2c2 has no function-entry
  hook. This repo's patch 0001 emits `W2C2_FUNCTION_ENTRY` in every
  generated function, and the host defines it as the comparison.
- **The limit is per fiber, stored on the instance.** Patch 0003 adds a
  `stackLimit` field to w2c2's `wasmModuleInstance`; the check reads
  `instance->stackLimit`, with no thread-local access. Each fiber stores
  its own limit, and every switch writes the incoming fiber's value into
  the kernel instance's field. Traps and reboots reset it. Only the kernel
  is generated code, so one field serves the whole guest.
- **Why not a counter.** A depth counter such as wasm2c's
  `WASM_RT_STACK_DEPTH_COUNT` would also need saving and restoring on every
  switch, and bounds frames by count, not by bytes.
- **The real stack pointer, not the frame address.** The check runs after
  the prologue and reads `sp` (one `mov` on aarch64). A frame address can
  sit a whole frame above `sp` (on arm64 it is the frame pointer, at the
  top of the frame), so a frame-address check would let a caller pass with
  its frame already below the limit, and the callee's pre-check frame
  would come on top: two frames below the limit. With `sp`, a passing
  caller has `sp >= limit`, so before any check can fire at most one
  pre-check frame lies below the limit.
- **Headroom.** The limit sits above the guard page with room for the
  largest pre-check frame of any generated function, plus the deepest C
  import, Rust device code, wasmi running a kwemu module, and trap
  reporting. For the pinned kernel the largest generated frame is 1,728
  bytes (G1 build, macOS arm64; measured from the prologues'
  stack-pointer adjustments). The size is set from G2 measurements.
- **The guard page is a last resort.** A fault there is a host bug: the
  process aborts with a crash report and is not treated as a guest trap.

After a trap, the root context releases all fibers of that guest. A new
boot builds fresh state. The generated C keeps no static mutable state that
would need resetting: G1 checks this with `nm`, after patch 0002 made
w2c2's function-export tables `const`.

### D5. Guest memory: one owner, raw pointers, no Rust references

**One owner.** A `GuestMemory` value in the host owns the guest memory for
one boot.
- It allocates the memory with `mmap`, at a fixed size and with fixed
  alignment.
- The memory never grows or moves (unkernel does not grow its memory).
- `GuestMemory` outlives every user of the memory: the generated kernel,
  every interpreter engine generation and every trampoline.

**Only the kernel thread touches guest memory.** This includes virtio
rings, block and network buffers, and the kernel's IRQ word. I/O threads
never read or write it: they post completions and interrupt requests to a
queue and signal the wakeup (D3). The kernel thread applies them when it
wakes, or in `sched_yield`.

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
- R17 is a gate: `interp` is not enabled anywhere, not even in tests
  against a live guest, until task 9.2 has settled the API.
- With a raw-pointer API, each engine generation makes its own binding.
  With `new_static`, at most one binding exists at a time: the old
  generation is dropped before a new one binds (D6).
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
   `env.memory`, and require the export `f` with kwemu's block type,
   `(i64, i64, i64, i64) -> i64` (`JitFn` in kwemu's `jitcore.zig`).
5. Instantiate in the current engine generation.
6. If WARM is set, call `f(0, 0, 0, 0)`. A trap here returns -1, like the JS
   host; writes made before it stay.
7. Create the slot's dispatch context for `f` and publish the trampoline
   entry into `slot` (see Trampolines). Save the original entry only if
   the slot has none saved, so that replacing a module keeps the true
   original.
8. Return the cost hint, using the JS host's thresholds.

**Replace.** When compile publishes module B into a slot that holds module
A, B's entry is published first, then A's dispatch context is released, A's
cached bytes are dropped, and A counts as retired toward the generation
budget. The saved original entry stays the one from before A.

**Free.** `kw_host_jit_free(slot)` restores the saved original entry at
once, then releases the slot's dispatch context. The instance is reclaimed
later. A free
of a slot with nothing saved is logged and ignored, as in the JS host. A
free of a slot evicted by a rebuild (below) is ignored silently.

**Traps.** A trap during a later call through the slot is a kernel trap
(D4). It is not a compile failure.

**Trampolines: one static C function, a context per slot.** A checked
`call_indirect` in the generated kernel calls `entry.func(entry.instance,
args...)`: it passes the table entry's instance pointer as the first
argument and does not dereference it (G1 read of w2c2 `b0df88f`). So one
static trampoline, `un_kwemu_trampoline(wasmModuleInstance* ctx, a, b, c,
d)`, serves every interpreted slot of the supported signature.
- The published entry is `{func = un_kwemu_trampoline, instance = ctx, type
  = &UN_KWEMU_TRAMPOLINE_TYPE}`. `ctx` is a host-owned dispatch context
  whose first member is a `wasmModuleInstance` header; it names the engine
  generation and the module's typed function.
- `UN_KWEMU_TRAMPOLINE_TYPE` is a static `const wasmFuncType` for
  `(i64, i64, i64, i64) -> i64` (`{4, "jjjj", 1, "j"}`): the trampoline's
  exact C signature and the type compile step 4 requires of `f`. The slot's
  original descriptor is not copied: a different original type would let
  a `call_indirect` of that type pass w2c2's structural check and call the
  trampoline through an incompatible function-pointer type. With the
  trampoline's own type, the slot takes `f`'s type, as
  `WebAssembly.Table.set(slot, f)` does in the JS host; calls of that type
  pass, any other traps with an indirect-call type mismatch, and the
  static descriptor outlives every entry.
- The trampoline is compiled code, so it works on iOS. It is host C, not
  generated code, so it runs no `W2C2_FUNCTION_ENTRY` check; the kernel
  frame that called it has already checked the stack.
- **Ordering.** A context is released only after the slot's original entry
  (or the replacing module's entry) has been published, so no table entry
  ever names a released context.
- **Traps.** The trampoline calls Rust through `extern "C"`; Rust returns a
  status before any trap transfer, which the trampoline performs (D2).
- **Bound.** There is no pool to exhaust. The number of live contexts is
  bounded by the generation budget (below), and eviction releases them all.
- Kernel entries that were never replaced keep their original function
  pointers.
- Each dispatch increments a counter, which the device acceptance check
  reads.

**Reclamation: evict everything, then start a new generation.**
- **Why a full rebuild.** A wasmi `Store` does not free instances, and wasmi
  2.x keeps translated functions in an append-only engine code map. So
  reclamation drops the whole `Engine` plus `Store`.
- **Budget.** Each generation has a budget: a count of modules and a total
  of input bytes. Every compile attempt that allocates in the engine
  counts, including attempts that fail after translation or instantiation.
- **Eviction is a separate step, before the compile transaction.** When
  the budget is used up, the next compile call first evicts:
  1. it restores every installed slot to its saved original entry, which is
     kwemu's stub;
  2. it releases all dispatch contexts;
  3. it drops the old generation entirely, including its memory binding;
  4. it creates a new generation.

  Only then does the compile transaction (steps 1–8 above) start. kwemu
  never reads the table, so eviction at a quiescent point is invisible to
  it, the same as if it had happened between two calls.
- **The failure contract is relative to the table after eviction.** "The
  slot is left as it was" means as it was when the transaction started.
  Suppose the requested slot held module A and the compile fails after an
  eviction: the slot holds kwemu's stub, never a partial new module. No module is
  re-instantiated, so the guest's memory and state are untouched, and the
  modules' own mutable globals need not be carried over. At most one memory
  binding exists at a time.
- **Why eviction is safe.** By kwemu's contract, a stub hands back at op 0.
  kwemu then interprets the block until its clock frees the slot and the
  block is compiled again. The cost is speed only, and G5 measures it.
- **Quiescence.** This happens inside compile, which is called from kernel
  code, so no interpreted frame can be active (D5).
- **Failure.** If creating the new generation (eviction step 4) fails, the
  slots are already stubs. That compile returns -1, and later compiles
  refuse until the next boot, like the JS host's retained-module limit.
  kwemu keeps interpreting.
- **Tests.**
  - With the backend still enabled: repeated failed installs that allocate
    (failing after translation or instantiation) use up the budget and
    trigger an eviction.
  - A failed compile into a slot holding a module: without eviction, the
    slot keeps the module; at an eviction boundary, the slot holds the
    stub.
  - Several evictions, then a failed generation creation, which latches
    refusal.
  - Throughout, the buffer is the same one, guest results match a run
    without eviction, and memory stays under one bound fixed before the
    test.

**Not supported.** Calls back into the kernel (the `TABLE` capability) are
not supported in N1.

### D7. Downloaded modules

**Isolation.** Each downloaded module gets its own engine and store and its
own memory. Modules run on a worker thread, not the kernel thread, so they
never stall the guest. Same wasmi version as D6.

**Limits.** Every limit is set by the host and enforced:
- input size: 16 MiB by default;
- memory: multi-memory is disabled, so the store's per-memory size cap is
  the total; table sizes and the number of instances and tables go through
  store limits;
- call depth, through the engine config;
- fuel and deadline: execution runs in fuel slices through resumable calls.
  - The total fuel and the wall-clock deadline are checked between slices.
    A module with no host calls therefore still stops within one slice of
    its deadline.
  - Downloaded modules with a wasm start section are rejected in N1. wasmi
    runs the start function through an ordinary call during instantiation,
    which offers no resumable slice for checking the deadline.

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
| net | virtio-net frames into a userspace TCP/IP stack (`smoltcp`) with the JS host's addresses (gateway `10.0.2.2`, DNS `10.0.2.3`, guest `10.0.2.15`). Guest TCP streams go through Wisp v1 to the configured proxy, as the pinned `wispBackend` does. Credentials follow M3 (`Authorization: Bearer`). A rejected credential stops the network, with no retry through any other path. No proxy means no network |
| DNS | As the pinned `wispBackend` does, the host answers a guest query itself with a synthetic address (it returned `198.18.0.1` in Codex's check) and remembers the name. A later connect to that address sends the original hostname in the Wisp CONNECT, and the proxy resolves it. The host never looks up a guest hostname itself |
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

The claim covers mappings made by the host's own code paths: the generated
kernel, the C and Rust host, wasmi and the device code. Mappings made by
the OS or system frameworks are out of scope.

**In the build.**
- All memory mapping in the host goes through one platform function, which
  refuses `PROT_EXEC` and `MAP_JIT`.
- An object-reference audit runs on each final binary.
  - The link map (`-Wl,-map` on Apple, `-Wl,-Map` on Android) identifies
    which objects and archive members shipped.
  - For each of those inputs, the undefined-symbol and relocation lists
    (`llvm-nm -u`, `llvm-objdump --reloc`) show whether it references
    `mmap`, `mprotect`, `vm_protect`, `vm_allocate`, `mach_vm_*` or
    `pthread_jit_write_protect_np`.
  - Each such object is either the platform function or an entry in an
    audited list, which records the call site and why it cannot request
    execute.
- On iOS, `codesign -d --entitlements` must show neither
  `dynamic-codesigning` nor any JIT entitlement.

**At run time.**
- Test builds intercept the mapping calls.
  - **Android:** `-Wl,--wrap=mmap,mmap64,mprotect` for the Android library.
  - **iOS:** a `__DATA,__interpose` section in the signed test executable
    itself, or in a signed embedded framework (Apple does not support a
    standalone dylib in an iOS app bundle). It covers calls from every
    image that binds through dyld stubs. dyld allows interposing only under
    some process policies, so this coverage is something G3 must
    demonstrate. If the signed build fails the positive control, the iOS
    test build uses an audited link-time wrapper of the host's own objects
    instead.
- The interceptor logs and rejects any executable request during three
  phases: boot, live kwemu dispatch and a downloaded-module run.
- **Positive control.** The same signed test configuration on each device
  makes one deliberate `PROT_EXEC` request, which must be logged and
  rejected. This proves the interceptor is active in that configuration.

### D11. Build and tests

**Build.**
- `build.rs` checks the kernel's SHA-256 and the w2c2 stamp (commit plus
  the SHA-256 of this repo's patches), runs the pinned w2c2 into `OUT_DIR`
  and compiles the split C with the `cc` crate.
- It also extracts the boot assets (D1) from the same hash-verified file.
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

- The generation-rebuild threshold and the memory bound for reclamation.
  Both are set from G5 data before the long-run test.
