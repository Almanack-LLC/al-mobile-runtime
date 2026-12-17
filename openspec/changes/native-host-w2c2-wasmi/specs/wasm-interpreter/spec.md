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

#### Scenario: Interpreting on an iPhone

- **GIVEN** a release-signed build on an iPhone with no debugger attached
- **WHEN** a downloaded module runs
- **THEN** it completes and no page is mapped executable after launch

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
- **THEN** compile returns -1 and the slot keeps its original entry

### Requirement: kwemu install and free protocol

With `interp`, a successful compile SHALL install the module's `f` into the
requested table slot and return 0, 1 or 2. A WARM flag SHALL call `f` once
with zero arguments before returning. `kw_host_jit_free(slot)` SHALL restore
the slot's original entry and release the module. [unverified]

#### Scenario: Install, call, free

- **WHEN** a module is compiled into slot S, called through S, and then S is freed
- **THEN** the call runs the interpreted `f`, and after free a call through S reaches the original function

#### Scenario: Long run does not leak

- **WHEN** a workload compiles and frees modules for 30 minutes
- **THEN** the interpreter's memory returns to within a recorded bound of its starting size

### Requirement: Invalid kwemu modules fail safely

A module that fails to parse, validate or instantiate SHALL make compile return
-1 and leave the slot unchanged. The guest SHALL continue on kwemu's
interpreter. [unverified]

#### Scenario: Corrupt bytes

- **WHEN** compile receives bytes that are not a valid module
- **THEN** it returns -1, the slot is unchanged and the guest keeps running

### Requirement: Traps inside kwemu modules

A trap while interpreting a kwemu module SHALL be reported to the kernel as a
kernel trap (the native-kernel-host trap requirement). Writes made before the
trap SHALL NOT be undone, and the block SHALL NOT be re-run. [decision]

#### Scenario: Out-of-bounds in a module

- **WHEN** an interpreted module accesses memory beyond the guest memory size
- **THEN** the guest ends with a reported trap and the app process keeps running

### Requirement: Downloaded modules are isolated

A downloaded module SHALL run in its own interpreter instance with its own
memory. It SHALL NOT access the kernel memory, the kernel's table or host
functions that were not granted to it. Its memory, run time and call depth
SHALL be limited by host settings. [decision]

#### Scenario: Import not granted

- **WHEN** a downloaded module imports a host function that was not granted
- **THEN** instantiation fails with an error naming the import

#### Scenario: Runaway module

- **WHEN** a downloaded module loops forever
- **THEN** it is stopped when its run-time limit is reached, and the guest and app keep running

### Requirement: Same interpreter on both platforms

iOS and Android SHALL use the same interpreter at the same pinned version, so
a module gives the same result on both. [decision]

#### Scenario: Cross-platform result

- **WHEN** the same captured module set runs on an iPhone and an Android arm64 device
- **THEN** return values, memory effects and traps match
