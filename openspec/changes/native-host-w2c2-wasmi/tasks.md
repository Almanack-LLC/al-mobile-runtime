# Tasks

Gates:
- G1: translate and link.
- G2: desktop boot.
- G3: iPhone boot.
- G4: Android arm64 boot.

Order set by the owner on 2026-12-17: iOS first, then Android. N1 is
measurement-only: no pass thresholds until it runs.
- G5: `off` vs `interp`.

A failed gate stops the change. Record what failed in
`docs/milestones/n1.md` and ask the owner before going on.

## 1. Docs and pins

- [x] 1.1 Add milestone N1 to `docs/architecture.md` section 12, with the gates above as its "done when". Rewrite section 11 (iOS) to point to this change. In `AGENTS.md`, replace "iOS is out of scope" with the N1 scope. Done in the proposal PR. Verify: `openspec validate native-host-w2c2-wasmi --strict` passes and the docs link to the change.
- [ ] 1.2 Add section 13.1 risks to `docs/architecture.md`:
  - R14: w2c2 translates the pinned kernel;
  - R15: fiber task switching;
  - R16: Android performance without V8 JIT;
  - R17: wasmi reclamation.
  Also add owner item O6 (App Store 2.5.2). Verify: every risk links to its gate.
- [ ] 1.3 Pin w2c2 (commit) and wasmi (version) in section 8, and extend `scripts/check-env.sh` to check them. Verify: `scripts/check-env.sh` fails with a wrong w2c2 commit and passes with the pinned one.

## 2. G1: translate, compile, link (macOS)

- [ ] 2.1 Create `ext/unkernel-native`. Its `build.rs` checks the SHA-256 of the vendored `unkernel.wasm` against section 8, runs the pinned w2c2 into `OUT_DIR` with split output and runtime checks on, and compiles the result. Verify: a wrong hash fails the build; a clean build succeeds and its time and text size are recorded in `docs/milestones/n1.md`.
- [ ] 2.2 Check what w2c2 produced against the binary:
  - all 84 imports are present as C symbols;
  - the 9 exports are present;
  - the table has 8,827 slots, and `call_indirect` checks types;
  - the start function runs;
  - the generated C has no static mutable state.
  Verify: a test enumerates the imports and exports from the wasm and from the C symbols and diffs them. If w2c2 fails any item, switch to WABT wasm2c per design D1, record why, and repeat 2.1–2.2.
- [ ] 2.3 Write the generated C-to-Rust import shim, with every Rust entry point wrapped in a panic guard that turns a panic into a kernel trap. Verify: a unit test whose import panics ends with a reported trap and no abort.

## 3. Fibers and traps

- [ ] 3.1 Implement the fiber layer (design D3): guard-paged stacks and an aarch64 switch, or `corosensei` if it builds for `aarch64-apple-ios` and `aarch64-linux-android`. Record which one was chosen and why. Verify: unit tests on macOS arm64 for create, switch, a dead-task free, 10,000 switches without leaks (RSS stable), and a guard-page hit reported as an error.
- [ ] 3.2 Implement `wasm_switch_to`, `poll_oneoff`, `sched_yield` and `proc_exit` on fibers, and stub `wasm_snapshot_point` to a no-op. Verify: unit tests with a fake kernel module that forks, switches and exits tasks in the same order unkernel does.
- [ ] 3.3 Implement trap handling (design D4): record the reason, return to the root context, release the guest's fibers, then allow a new boot. Verify: tests for an out-of-bounds load, an `unreachable`, a bad `call_indirect` and a stack overflow each report the matching reason, and a second boot in the same process works.

## 4. Devices and app API

- [ ] 4.1 Port console/serial, clocks, random and the WASI fd calls from the pinned JS host. Verify: the kernel boot log on the desktop matches Node's up to timestamps.
- [ ] 4.2 Port the block devices: read-only erofs from the bundled image plus the in-memory overlay. Verify: the image hash is unchanged after a guest write; after a reboot the write is gone.
- [ ] 4.3 Port the vsock guest agent (`spawn`, `exec`, pty, resize, exit status). Verify: a test runs `/bin/sh -l` in an 80x24 pty, resizes it to 100x30, and reads `30 100` from `stty size`.
- [ ] 4.4 Make fb, usb, input, camera, bt, sound and shm report absent. Verify: the guest boots, and no `/dev/fb*` exists.
- [ ] 4.5 Expose the C-ABI app API (design D9) and build the `unkernel-native` macOS CLI on it. Verify: `unkernel-native run -- uname -a` prints `aarch64`.

## 5. G2: desktop boot and differential tests

- [ ] 5.1 Run the M1 checks on macOS arm64 with the JIT backend `off`. Verify: `uname -a`, `/etc/alpine-release` = `3.24.4` and the overlay root pass, and are recorded in `docs/milestones/n1.md`.
- [ ] 5.2 Add a differential suite: a fixed guest command list run on the native CLI and on Node 24 with the same kernel and image, comparing exit codes and normalized output. Verify: the suite passes, and runs in CI on macOS.
- [ ] 5.3 Measure against the Node host on the same Mac: boot to ready, `seq 100000 | sort -r`, gzip of a 10 MB file, `sha256sum`, RSS, and the overhead of bounds checks (checks on vs off, desktop only). Verify: the numbers are recorded in `docs/milestones/n1.md`. Set fiber stack size from the measured maximum depth.
- [ ] 5.4 Run the 200-process fork scenario and `echo c > /proc/sysrq-trigger` followed by a reboot. Verify: both pass the spec scenarios.

## 6. Network through Wisp

- [ ] 6.1 Implement virtio-net with a userspace TCP/IP stack and Wisp v1 streams to a configured proxy, using the authentication from the M3 design. Do not add a direct-socket backend. Verify: with no proxy, `wget -T 5` fails and the host opens no socket; with the M3 Wisp test server, `wget` succeeds and the server logs the stream.

## 7. G3: iPhone

- [ ] 7.1 Build an XCFramework and a minimal SwiftUI test app (one console view). Sign it with a development profile and install it on an iPhone. Run without a debugger attached. Verify: the M1 checks pass, and the record names the iPhone model, iOS version, commit SHA and app build.
- [ ] 7.2 Repeat with a release (ad hoc or TestFlight) signature. Check that no page is mapped executable after launch: look up executable regions in the process with `vm_region` from inside the test app, before and after boot. Verify: the region list does not change, and the result is recorded.
- [ ] 7.3 Repeat the 5.3 measurements and the 200-process scenario on the iPhone, and record the RSS peak and any jetsam event. Verify: recorded in `docs/milestones/n1.md`.

## 8. G4: Android arm64

- [ ] 8.1 Build the arm64 executable with the pinned NDK and run the M1 checks and the differential command list over `adb shell`. Verify: the record names the device, Android version, commit SHA and binary SHA-256.
- [ ] 8.2 Build a minimal APK that links the library and boots the guest in-app. Repeat the M1 checks and the 5.3 measurements, against the Node host APK on the same device. Verify: recorded in `docs/milestones/n1.md`.

## 9. wasmi: kwemu backend and downloaded modules

- [ ] 9.1 On the desktop, with Node and V8, capture real kwemu modules under `AVAILABLE | MEM32`: hot integer, memory-access and hand-back blocks. Store their bytes, inputs, return values and memory diffs as test vectors (small files, not binaries over 1 MB). Verify: at least 100 modules are captured, and each replays to the same result on V8.
- [ ] 9.2 Implement the `interp` backend (design D6):
  - validation and rejection of any import but `env.memory`;
  - the `Memory::new_static` view of the kernel memory;
  - the trampoline pool;
  - WARM, `free`, the cost hint;
  - the `Store` rebuild.
  Verify: the 9.1 vectors match on macOS, and unit tests cover a corrupt module, an `env.table` import, pool exhaustion and a trap inside a module.
- [ ] 9.3 Implement downloaded modules (design D7): separate `Store`, granted imports, fuel and memory limits. Verify: tests for an ungranted import (the error names it), an infinite loop stopped by fuel, and a memory limit.
- [ ] 9.4 Run the 9.1 vectors and the downloaded-module tests on the iPhone, then the Android arm64 device. Verify: results match the desktop; recorded per device.

## 10. G5: `off` vs `interp`

- [ ] 10.1 On the desktop, the iPhone and the Android arm64 device, run paired measurements of the 5.3 workloads plus an `ash` loop, once with `off` and once with `interp`. Record:
  - compile count and hand-back count;
  - install time p50/p95;
  - peak memory;
  - a 30-minute compile/free run and its memory before and after.
  Verify: recorded in `docs/milestones/n1.md`. Keep `off` as the default on any platform where `interp` is not faster, and state the default per platform in the record.
- [ ] 10.2 Update the risk rows R14–R17 to verified or disproved, with device, OS version and record references. Verify: section 13 matches the record.

## 11. Device check

- [ ] 11.1 Final checks:
  - **iOS (first):** on an iPhone, the release-signed test app from 7.2. Record the model, iOS version and build.
  - **Android:** on an arm64 device, the in-app APK from 8.2. Record the device model, Android version, commit SHA and APK SHA-256.
  - **On both:** run the M1 checks, the differential command list, the 200-process scenario, the panic-and-reboot scenario and the 9.1 vectors.
  - **Record:** `docs/milestones/n1.md`.
  - The StarView (Android 8.1, armeabi-v7a) is not used: it cannot run arm64 code, and N1 has no armeabi-v7a target. The device lock in Herdr applies to any shared device.
