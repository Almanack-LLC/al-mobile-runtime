# Spec Delta

## Purpose

Runs WebAssembly obtained at run time with an interpreter, on iOS and Android,
without creating executable memory. It covers kwemu's JIT modules, which run
on the kernel's memory, and downloaded modules, which are isolated.

Markers: every requirement here is designed, not built (milestone N1,
`docs/architecture.md` section 12).

## ADDED Requirements

### Requirement: No executable memory at run time

Run-time wasm SHALL be executed only by an interpreter linked into the app.
The host SHALL NOT generate machine code or map pages executable for it, on
iOS or Android. [decision]

#### Scenario: Interpreting on each device

- **GIVEN** a test build on an iPhone with a release signature and no debugger, and on an Android arm64 device
- **WHEN** live kwemu modules are dispatched and a downloaded module runs
- **THEN** both complete and the `mmap`/`mprotect` wrapper records no executable request

### Requirement: kwemu JIT backend is selectable and off by default

The host SHALL support two settings for kwemu's dynamic modules: `off` and
`interp`. With `off`, `kw_host_jit_caps` SHALL return 0. With `interp`, it
SHALL return exactly `AVAILABLE | MEM32`. The default SHALL be `off` on every
platform until a recorded measurement shows `interp` is faster on that
platform. [decision]

#### Scenario: Default boot

- **WHEN** the guest boots without a JIT setting
- **THEN** `kw_host_jit_caps` returns 0 and guest programs run on kwemu's interpreter

#### Scenario: Interpreter selected

- **WHEN** the guest boots with `interp`
- **THEN** `kw_host_jit_caps` returns `AVAILABLE | MEM32`, with no `TABLE`, `SHARED`, `SIMD` or chaining bits

#### Scenario: Live dispatch on a device

- **WHEN** a hot guest loop runs on an iPhone or an Android arm64 device with `interp`
- **THEN** at least one module is installed and at least one call reaches it through the kernel table, and with `off` no compile call happens

### Requirement: kwemu modules run on the kernel memory

With `interp`, a module passed to `kw_host_jit_compile` SHALL be interpreted
against the kernel's own linear memory at the same offsets. Its writes SHALL
be visible to the kernel and the kernel's writes to it, with no copy. A
module that imports anything other than `env.memory` SHALL be rejected with
-1. [unverified]

#### Scenario: Shared writes

- **WHEN** a captured kwemu module writes guest registers in kernel memory and returns
- **THEN** the kernel reads the same values the Node/V8 host produces for the same module and input

#### Scenario: Unexpected import

- **WHEN** a module imports `env.table`
- **THEN** compile returns -1 and the slot keeps the entry it had when the compile transaction started

### Requirement: kwemu install and free protocol

With `interp`, compile SHALL validate the slot and byte range as the pinned JS
host does, instantiate the module, run WARM if set, then publish `f` into the
slot and return 0, 1 or 2. Free SHALL restore the slot's original entry at
once; the module's memory MAY be reclaimed later. [unverified]

#### Scenario: Install, call, free

- **WHEN** a module is compiled into slot S, called through S, and then S is freed
- **THEN** the call runs the interpreted `f`, and after free a call through S reaches the original function

#### Scenario: Replace then free

- **WHEN** slot S receives module A, then module B, then is freed
- **THEN** S holds the entry it had before A

#### Scenario: Failed compile at an eviction boundary

- **GIVEN** slot S holds module A and the generation budget is used up
- **WHEN** a compile into S fails validation
- **THEN** compile returns -1 and S holds its original stub, not A and not a partial module

#### Scenario: WARM fails

- **WHEN** a module traps during its WARM call
- **THEN** compile returns -1 and S keeps the entry it had when the compile transaction started

#### Scenario: Bad slot or range

- **WHEN** compile gets slot 0, a slot beyond the table, a length of 0 or above 1 MiB, or a range outside memory
- **THEN** it returns -1 and the table is as it was when the compile transaction started

#### Scenario: Eviction keeps results

- **WHEN** reclamation evicts all installed modules during a guest workload
- **THEN** the workload's output matches a run without eviction, and evicted slots hold their original entries

#### Scenario: Long run does not leak

- **WHEN** a workload compiles and frees modules for 30 minutes, across several reclamation rounds
- **THEN** interpreter memory stays under a bound fixed before the test, the guest keeps producing correct results through each round, and the guest memory buffer is the same buffer throughout

### Requirement: Invalid kwemu modules fail safely

A module that fails to parse, validate or instantiate SHALL make compile return
-1 and leave the slot as it was when the compile transaction started (after any eviction). The guest SHALL continue on kwemu's
interpreter. [unverified]

#### Scenario: Corrupt bytes

- **WHEN** compile receives bytes that are not a valid module
- **THEN** it returns -1, the slot is as it was when the compile transaction started, and the guest keeps running

### Requirement: Traps inside kwemu modules

A trap during dispatch of an installed kwemu module SHALL be reported to the kernel as a
kernel trap (the native-kernel-host trap requirement). Writes made before the
trap SHALL NOT be undone, and the block SHALL NOT be re-run. [decision]

#### Scenario: Out-of-bounds in a module

- **WHEN** an installed module, called through its slot, accesses memory beyond the guest memory size
- **THEN** the guest ends with a reported trap and the app process keeps running

### Requirement: Downloaded modules are isolated

A downloaded module SHALL run in its own interpreter instance and memory,
off the kernel thread. It SHALL NOT reach the kernel memory, the kernel's
table or ungranted host functions. Input size, memory, tables, instances,
call depth, fuel and wall-clock time SHALL be limited by host settings.
[decision]

#### Scenario: Import not granted

- **WHEN** a downloaded module imports a host function that was not granted
- **THEN** instantiation fails with an error naming the import

#### Scenario: Runaway module

- **WHEN** a downloaded module loops forever
- **THEN** it is stopped when its fuel or wall-clock limit is reached, and the guest and app keep running

#### Scenario: Deadline with fuel left

- **WHEN** a module with no imports runs past its wall-clock deadline while total fuel remains
- **THEN** it is stopped within one fuel slice of the deadline

#### Scenario: Start section

- **WHEN** a downloaded module has a wasm start section
- **THEN** loading fails with an error naming the start section, before instantiation

#### Scenario: Oversized input

- **WHEN** the app passes module bytes above the input size limit
- **THEN** loading fails before validation starts

#### Scenario: Granted host function is bounded

- **WHEN** a module calls a granted host function repeatedly in a loop
- **THEN** each call finishes within that function's documented bound and the deadline still stops the module

### Requirement: Same interpreter on both platforms

iOS and Android SHALL use the same interpreter at the same pinned version, so
a module gives the same result on both. [decision]

#### Scenario: Cross-platform result

- **WHEN** the same captured module set runs on an iPhone and an Android arm64 device
- **THEN** return values, memory effects and traps match
