# Tasks

Gates:
- G1: translate and link.
- G2: desktop boot.
- G3: iPhone boot.
- G4: Android arm64 boot.
- G5: `off` vs `interp`.

Order set by the owner on 2026-12-17: iOS first, then Android. N1 is
measurement-only: no pass thresholds until it runs.

A failed gate stops the change. Record what failed in
`docs/milestones/n1.md` and ask the owner before going on.

## 1. Docs and pins

- [x] 1.1 Add milestone N1 to `docs/architecture.md` section 12, with the gates above as its "done when". Rewrite section 11 (iOS) to point to this change. In `AGENTS.md`, replace "iOS is out of scope" with the N1 scope. Done in the proposal PR. Verify: `openspec validate native-host-w2c2-wasmi --strict` passes and the docs link to the change.
- [x] 1.2 Add risks R14–R17 to `docs/architecture.md` section 13.1, each linked to its gate:
  - R14: w2c2 translates the pinned kernel (G1);
  - R15: fiber task switching and stack exhaustion (G2);
  - R16: Android performance without V8's JIT (G4);
  - R17: the shared-memory API in wasmi and bounded reclamation (G5).
  Add owner item O6 (App Store guideline 2.5.2 for downloaded wasm) next to O5 (licenses). Verify: every risk names its gate.
- [x] 1.3 Pin w2c2 (commit) and wasmi (version) in section 8, next to the `unkernel.wasm` SHA-256 already recorded there. Extend `scripts/check-env.sh` to check all three (opt-in with `--n1`, so the Node APK job is unchanged). Verify: the script fails for a wrong w2c2 commit, a stale w2c2 patch stamp or a wrong kernel hash, and passes with the pins.

## 2. G1: translate, compile, link (macOS)

- [x] 2.1 Create `ext/unkernel-native`. Its `build.rs` checks the kernel's SHA-256, runs the pinned w2c2 into `OUT_DIR` with split output and runtime checks on, and compiles the result. Verify: a wrong hash fails the build; a clean build succeeds; build time and text size are recorded in `docs/milestones/n1.md`.
- [x] 2.2 Add a linked smoke test built with the same pipeline and checks (design D1):
  - the start function runs;
  - host and generated code see each other's writes at the same memory offsets;
  - a `call_indirect` with the wrong type traps;
  - the overlong `call_indirect` encoding and multivalue work;
  - the generated C has no static mutable state.
  Verify: the test passes on macOS. If w2c2 fails, record why, build the wasm2c runtime adapter (memory, table entries, traps), and repeat 2.1–2.2.
- [x] 2.3 Confirm or add a per-fiber stack-pointer (or saved/restored depth) check at function entry in the generated code, with headroom for imports, wasmi and trap reporting (design D4). The check compares the real stack pointer after the prologue, so the headroom covers the largest single pre-check frame plus the host-call and trap reserves. Verify: a module that recurses without limit traps through the normal path, not at the guard page; a large-frame caller at the threshold entering a large-frame callee reports stack exhaustion before the guard page is touched; with one fiber parked deep and another exhausting its stack, only the running fiber traps and a reboot works.
- [x] 2.4 Write the C import layer and the Rust boundary (design D2): every import is C; Rust runs under `catch_unwind` and returns a status; only C performs a trap or an exit. Verify: a test whose Rust import panics ends with a reported trap, and a test that inspects parked fibers finds no Rust frame on them.
- [x] 2.5 Add the executable-memory build check (design D10): the single platform mapping function, and the object-reference audit (link map for what shipped; undefined symbols and relocations per input object) with the audited list. Verify: a deliberate `mprotect(PROT_EXEC)` in a test object fails the check.

## 3. Fibers, idle wait and traps

- [x] 3.1 Implement the fiber layer (design D3): guard-paged stacks and an aarch64 switch, or `corosensei` if it builds for `aarch64-apple-ios` and `aarch64-linux-android`. Record the choice and why. Verify: unit tests on macOS arm64 for create, switch, 10,000 switches with stable RSS, and freeing a dead stack from another stack.
- [x] 3.2 Implement `wasm_switch_to` as in the pinned JS host. Verify: with a fake kernel module, tests show that
  - a new task starts in `ret_from_fork(prev, next)`;
  - a resumed task's switch returns `prev`;
  - a dead task is never resumed and its stack is freed before further guest work;
  - a new task replaces any stale parked fiber with the same ID;
  - an unknown task ends the guest;
  - a switch while the guest is ending goes to the root context;
  - `wasm_stack_drop` frees a parked task's fiber.
- [x] 3.3 Implement `poll_oneoff`, `sched_yield` and `proc_exit` (design D3). Verify these cases:
  - a ready subscription returns at once;
  - a clock-only wait returns on time with no I/O;
  - an I/O completion and a host wakeup each end a wait early;
  - `sched_yield` drains the queues without switching;
  - `proc_exit` never returns;
  - the kernel thread's CPU time during a 2 s idle wait is recorded.
- [x] 3.4 Implement trap handling (design D4). Verify: an out-of-bounds load, an `unreachable`, a bad `call_indirect`, a host-import failure and deep recursion each report their reason; all fibers are released; a second boot in the same process works.

## 4. Devices and app API

- [ ] 4.1 Port console/serial, clocks, random and the WASI fd calls from the pinned JS host. Verify: the kernel boot log on the desktop matches Node's up to timestamps.
- [ ] 4.2 Port the block devices: read-only erofs from the bundled image, plus the in-memory overlay. Verify: the image hash is unchanged after a guest write, and after a reboot the write is gone.
- [x] 4.3 Port the vsock guest agent (`spawn`, `exec`, pty, resize, exit status). Also add `spawn` and a guest `poweroff` to the app API (D9's remaining calls), and `run -- CMD` to the CLI. Verify:
  - `/bin/sh -l` in an 80x24 pty, resized to 100x30, prints `30 100` for `stty size`;
  - `unkernel-native run -- uname -a` prints `aarch64` and exits with the command's status;
  - `un_app_poweroff` shuts the guest down cleanly, with halt code 0.
- [x] 4.4 Make fb, usb, input, camera, bt, sound and shm report absent. Verify: the guest boots and no `/dev/fb*` exists.
- [x] 4.5 Expose the C-ABI app API subset `boot`, `write`, `resize`, `read` (events), `stop` (cooperative host stop) and `set_jit` (off only) (design D9), and build the `unkernel-native` macOS CLI on it. Verify:
  - `tests/cli.rs` drives the CLI over piped stdin: it waits for the shell's cursor-position query, replies, runs `uname -a`, and sees `aarch64`;
  - a line written to an idle shell ends the host's idle wait by a host wakeup before the wait's clock deadline, with the echo latency recorded.
- [x] 4.6 Extract `unkernel.initrd` and `unkernel.cmdline` from the hash-verified kernel in `build.rs` and embed them; implement the JS host's override rules (design D1, "Boot assets"). Verify: the embedded bytes match `WebAssembly.Module.customSections` on the same file; a boot with no override uses them; a caller's initrd or command line replaces them as in the JS host.

## 5. G2: desktop boot and differential tests

- [ ] 5.1 Run the M1 checks on macOS arm64 with the JIT backend `off`. Verify: `uname -a`, `/etc/alpine-release` = `3.24.4` and the overlay root pass, and are recorded in `docs/milestones/n1.md`.
- [ ] 5.2 Add the differential suite: a fixed guest command list run on the native CLI and on Node 24, with the same kernel and image, comparing exit codes and normalized output. Verify: the suite passes and runs in CI on macOS.
- [ ] 5.3 Measure the native host against the Node host on the same Mac:
  - boot to ready;
  - `seq 100000 | sort -r`;
  - gzip of a 10 MB file;
  - `sha256sum`;
  - RSS;
  - the cost of bounds checks, on vs off (desktop only).
  Verify: the numbers are recorded, and the fiber stack size is set from the measured maximum depth.
- [ ] 5.4 Run the 200-process scenario, `sleep 2` and `echo c > /proc/sysrq-trigger` followed by a reboot. Verify: each passes its spec scenario.

## 6. Network through Wisp

- [ ] 6.1 Implement virtio-net with `smoltcp` at the JS host's addresses, and forward TCP streams and DNS through Wisp v1 with the M3 credential (design D8). Add no direct-socket backend. Verify against the M3 Wisp test server:
  - with no proxy, `wget -T 5` fails and the host opens no socket;
  - with a valid credential, the guest's DNS query gets a synthetic address from the host, `wget` against an allowed hostname succeeds, the Wisp CONNECT carries the original hostname, and the host makes no DNS lookup of it;
  - with a wrong credential, it fails, the rejection is reported, and only the rejected handshake is seen.

## 7. G3: iPhone

- [ ] 7.1 Build an XCFramework and a minimal SwiftUI test app (one console view). Install it on an iPhone with a development signature, and run it without a debugger attached. Verify: the M1 checks pass, and the record names the iPhone model, iOS version, commit SHA and app build.
- [ ] 7.2 Repeat with a release signature (ad hoc or TestFlight). Run the D10 checks: `codesign -d --entitlements` shows no JIT or dynamic-codesigning entitlement; the positive control of the interposer (built into the signed test executable or a signed embedded framework) is logged and rejected; no other executable request is logged during boot. Verify: all three results are recorded.
- [ ] 7.3 On the iPhone, run the 5.3 measurements, the 200-process scenario, `sleep 2`, deep recursion, and panic-and-reboot. Record the RSS peak and any jetsam event. Verify: recorded in `docs/milestones/n1.md`.

## 8. G4: Android arm64

- [ ] 8.1 Build the arm64 executable with the pinned NDK, and run the M1 checks and the differential command list over `adb shell`. Verify: the record names the device, Android version, commit SHA and binary SHA-256.
- [ ] 8.2 Build a minimal APK that links the library and boots the guest in-app. Repeat the M1 checks, the 5.3 measurements, deep recursion and panic-and-reboot, against the Node host APK on the same device. Run the D10 runtime check with `-Wl,--wrap`, including its positive control. Verify: recorded in `docs/milestones/n1.md`.

## 9. wasmi: kwemu backend and downloaded modules

- [ ] 9.1 On the desktop with Node and V8, capture real kwemu modules under `AVAILABLE | MEM32`: hot integer, memory-access and hand-back blocks. Store their bytes, inputs, return values and memory diffs as small test vectors. Verify: at least 100 modules are captured, and each replays to the same result on V8.
- [ ] 9.2 Gate: resolve how wasmi accesses guest memory (design D5, R17) before any `interp` run against a live guest, in this order:
  1. a raw-pointer memory API in wasmi;
  2. a vendored patch adding one;
  3. `new_static` with a written safety argument reviewed by another agent.
  Verify: the choice and the review are recorded, and a test shows a write from C and a write from wasmi are each visible to the other at the same offset.
- [ ] 9.3 Implement the compile transaction, `free`, the single trampoline and the per-slot dispatch contexts (design D6). Verify against the 9.1 vectors on macOS, plus unit tests for:
  - bad slot or range;
  - an `env.table` import;
  - a corrupt module;
  - a failed WARM, which leaves the slot unchanged;
  - replace then free, which restores the original entry and releases A's context only after B's entry is published (repeated replacement of one slot keeps one live context for it);
  - an interpreted slot carries the trampoline's static type `(i64, i64, i64, i64) -> i64`: a `call_indirect` of that type reaches the module, any other type traps with an indirect-call type mismatch;
  - a trap during a later dispatch, which ends the guest.
- [ ] 9.4 Implement reclamation by eviction and engine generation, with a budget that counts every allocating attempt (design D6). Verify:
  - with the backend enabled, repeated allocating failed installs use up the budget and trigger an eviction;
  - a failed compile into a slot holding a module keeps the module without eviction, and leaves the stub at an eviction boundary;
  - evicted slots hold their original entries, and a later `free` of one is ignored;
  - after several evictions, a failed generation creation latches refusal (-1);
  - throughout, the buffer is the same one, guest results match a run without eviction, and memory stays under one bound fixed before the test.
- [ ] 9.5 Implement downloaded modules (design D7). Verify with tests for:
  - an ungranted import, whose error names it;
  - input above the size limit;
  - an infinite loop stopped by fuel;
  - a module with no imports stopped by the deadline while total fuel remains;
  - a module with a wasm start section rejected at load, distinct from a module whose exported function has no imports;
  - a memory limit, with multi-memory disabled;
  - a granted host function that stays within its documented bound;
  - modules running on the worker thread, never on the kernel thread.
- [ ] 9.6 On the iPhone, then the Android arm64 device, run the 9.1 vectors, the 9.5 tests and a live `interp` guest workload. Verify:
  - results match the desktop;
  - at least one live install and dispatch through the kernel table happen with `interp`, and no compile call happens with `off`;
  - the D10 interceptor's positive control is rejected, and no other executable request is logged during live dispatch or the downloaded-module run.
  Results are recorded per device.

## 10. G5: `off` vs `interp`

- [ ] 10.1 On the desktop, the iPhone and the Android arm64 device, run paired measurements of the 5.3 workloads plus an `ash` loop, with `off` and with `interp`. Record:
  - compile, dispatch and hand-back counts;
  - install time p50/p95;
  - peak memory;
  - a 30-minute compile and free run across several reclamation rounds, with memory before and after.
  Verify: everything is recorded, and the default (`off` unless `interp` is faster) is stated per platform.
- [ ] 10.2 Update R14–R17 to verified or disproved, with device, OS version and record references. Verify: section 13 matches the record.

## 11. Device check

- [ ] 11.1 Final checks:
  - **iOS (first):** on an iPhone, the release-signed test app from 7.2. Record the model, iOS version and build.
  - **Android:** on an arm64 device, the in-app APK from 8.2. Record the device model, Android version, commit SHA and APK SHA-256.
  - **On both:**
    - the M1 checks;
    - the differential command list;
    - the 200-process scenario, `sleep 2`, deep recursion and panic-and-reboot;
    - the 9.1 vectors and live `interp` dispatch;
    - the D10 executable-memory checks.
  - **Record:** `docs/milestones/n1.md`.
  - The StarView (Android 8.1, armeabi-v7a) is not used: it cannot run arm64 code, and N1 has no armeabi-v7a target. The Herdr device lock applies to any shared device.
