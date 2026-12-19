//! Task 3.4: trap handling on fibers (design D4). Each fault is raised on
//! a running task while two others are parked (one about 50 KiB deep); the
//! guest must end with the fault's reason, release every fiber, reset the
//! kernel instance's stack limit, and boot again. Run with
//! `mise run n1-test` (one test thread).

use std::ffi::CStr;
use std::ptr;

use unkernel_native::boundary::last_panic_message;
use unkernel_native::ffi::*;
use unkernel_native::{RunEnd, Trap};

const STACK: usize = 256 << 10;
const HEADROOM: usize = 32 << 10;
const BAD: u64 = 0xBAD;

struct Run {
    end: RunEnd,
    log: Vec<u64>,
    live: usize,
}

fn run(scen: i32, smoke: *mut UnSmoke) -> Run {
    let mut log = [0u64; 64];
    let (mut n, mut live, mut msg) = (0usize, 0usize, ptr::null());
    let r = unsafe { un_guest_test_run(scen, smoke, STACK, HEADROOM, log.as_mut_ptr(), log.len(), &mut n, &mut live, &mut msg) };
    Run { end: RunEnd::from_code(r), log: log[..n].to_vec(), live }
}

struct Smoke(*mut UnSmoke);
impl Smoke {
    fn new() -> Smoke {
        let mut p = ptr::null_mut();
        assert_eq!(unsafe { un_smoke_new(&mut p) }, 0);
        Smoke(p)
    }
}
impl Drop for Smoke {
    fn drop(&mut self) {
        unsafe { un_smoke_free(self.0) }
    }
}

const FAULT_RUST_END: i32 = 100;
const FAULT_RUST_PANIC: i32 = 101;
const FAULT_C_IMPORT: i32 = 102;

/// Raises `fault` on task 4 with tasks 2 and 3 parked; checks the reason,
/// that nothing ran after the fault, that every fiber is gone and the
/// stack limit is reset, and that a second boot works.
fn fault(fault: i32, a: u32, b: u32, want: RunEnd) {
    let s = Smoke::new();
    unsafe { un_guest_test_set_fault(fault, a, b) };
    let r = run(16, s.0);
    assert_eq!(r.end, want, "fault {fault} ({a}, {b})");
    // live fibers before the fault: boot + tasks 2 and 3; then the limit after the run.
    assert_eq!(r.log, [3, 0], "fault {fault}: log {:x?} (0x{BAD:x} means code ran after the fault)", r.log);
    assert_eq!(r.live, 0, "fault {fault}: fibers left");
    let again = run(1, ptr::null_mut());
    assert_eq!(again.end, RunEnd::Returned, "fault {fault}: second boot");
    assert_eq!(again.live, 0);
}

#[test]
fn an_out_of_bounds_load_reports_its_reason() {
    fault(OP_LOAD, 65534, 0, RunEnd::Trap(Trap::MemoryOutOfBounds));
}

#[test]
fn unreachable_reports_its_reason() {
    fault(OP_BOOM, 0, 0, RunEnd::Trap(Trap::Unreachable));
}

#[test]
fn a_bad_call_indirect_reports_its_reason() {
    fault(OP_CALL, 1, 41, RunEnd::Trap(Trap::IndirectCallTypeMismatch));
    fault(OP_CALL, 5, 41, RunEnd::Trap(Trap::TableOutOfBounds));
}

#[test]
fn host_import_failures_report_their_reason() {
    // A Rust import asks C to end the guest (here: reason 101).
    fault(FAULT_RUST_END, 101, 0, RunEnd::UnexpectedImport);
    // A Rust import panics.
    fault(FAULT_RUST_PANIC, 0, 0, RunEnd::HostPanic);
    assert_eq!(last_panic_message().as_deref(), Some("test import panicked on 13"));
    // A C import fails.
    fault(FAULT_C_IMPORT, 0, 0, RunEnd::UnexpectedImport);
    let name = unsafe { CStr::from_ptr(un_last_unexpected_import()) }.to_string_lossy().into_owned();
    assert_eq!(name, "test_missing_import");
}

#[test]
fn deep_recursion_reports_stack_exhaustion() {
    fault(OP_RECURSE, 1, 0, RunEnd::StackExhausted);
}

/// The real kernel boots on the boot fiber and ends at its first import
/// (all imports are stubs until group 4), then boots again.
#[test]
fn the_kernel_ends_on_a_fiber_at_its_first_import_and_boots_again() {
    for round in 0..2 {
        let mut k = ptr::null_mut();
        assert_eq!(unsafe { un_kernel_new(1024, &mut k) }, 0);
        unsafe { un_guest_test_set_kernel(k) };
        let r = run(17, ptr::null_mut());
        assert_eq!(r.end, RunEnd::UnexpectedImport, "round {round}");
        assert_eq!(r.log, [0], "round {round}: nothing after the import ran; limit reset");
        assert_eq!(r.live, 0);
        let name = unsafe { CStr::from_ptr(un_last_unexpected_import()) }.to_string_lossy().into_owned();
        assert!(name.contains("args_sizes_get") || name.contains("argsX5FsizesX5Fget"), "round {round}: {name}");
        unsafe { un_guest_test_set_kernel(ptr::null_mut()) };
        unsafe { un_kernel_free(k) };
    }
}
