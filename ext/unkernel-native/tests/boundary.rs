//! Task 2.4: the C import layer and the Rust boundary (design D2).
//! Run with `mise run n1-test` (one test thread).

use std::ffi::CStr;
use std::ptr;

use unkernel_native::RunEnd;
use unkernel_native::boundary::last_panic_message;
use unkernel_native::ffi::*;

struct Run {
    end: RunEnd,
    log: Vec<u64>,
    live: usize,
    frames: Vec<String>,
    complete: bool,
}

fn run(scen: i32) -> Run {
    let mut log = [0u64; 64];
    let (mut n, mut live, mut msg) = (0usize, 0usize, ptr::null());
    let r = unsafe { un_guest_test_run(scen, ptr::null_mut(), 256 << 10, 32 << 10, log.as_mut_ptr(), log.len(), &mut n, &mut live, &mut msg) };
    let _ = (!msg.is_null()).then(|| unsafe { CStr::from_ptr(msg) });
    let mut bt = [0usize; 64];
    let mut complete = 0;
    let nbt = unsafe { un_guest_test_backtrace(bt.as_mut_ptr(), bt.len(), &mut complete) };
    let frames = bt[..nbt].iter().map(|&a| name(a)).collect();
    Run { end: RunEnd::from_code(r), log: log[..n].to_vec(), live, frames, complete: complete != 0 }
}

/// The symbol a return address falls in (the call instruction is just
/// before it); `?0x…` if it resolves to nothing.
fn name(addr: usize) -> String {
    let mut out = format!("?{addr:#x}");
    backtrace::resolve((addr - 1) as *mut std::ffi::c_void, |sym| {
        if let Some(n) = sym.name() {
            out = n.to_string();
        }
    });
    out
}

/// The walk is trustworthy: it reached the fiber's base through in-stack
/// records, and every frame resolved to a symbol, so none can hide a Rust
/// frame.
fn assert_walk_is_complete(r: &Run) {
    assert!(r.complete, "the frame walk stopped before the fiber's base: {:?}", r.frames);
    assert!(r.frames.len() >= 3, "too few frames: {:?}", r.frames);
    let unresolved: Vec<_> = r.frames.iter().filter(|f| f.starts_with('?')).collect();
    assert!(unresolved.is_empty(), "unresolved frames {unresolved:?} in {:?}", r.frames);
}

/// A Rust frame: a demangled Rust path, a still-mangled Rust name, or a
/// Rust function C calls (named `un_rs_*` by the boundary's naming rule).
fn is_rust(name: &str) -> bool {
    let n = name.trim_start_matches('_');
    name.contains("::") || n.starts_with("ZN") || name.starts_with("_R") || n.starts_with("un_rs_")
}

#[test]
fn a_parked_fiber_holds_no_rust_frame_after_a_rust_import_returned() {
    let r = run(13);
    assert_eq!(r.end, RunEnd::Returned);
    assert_eq!(r.log, [42, 1], "the Rust import returned 42, then task 2 parked and was walked");
    assert_eq!(r.live, 0);
    assert_walk_is_complete(&r);
    // The walk reaches the task's entry through the C frames that parked it
    // (un_fiber_switch tail-calls the swap, so it has no frame of its own).
    for want in ["un_wasm_switch_to", "ret_from_fork", "task_entry"] {
        assert!(r.frames.iter().any(|f| f.contains(want)), "{want} missing from {:?}", r.frames);
    }
    let rust: Vec<_> = r.frames.iter().filter(|f| is_rust(f)).collect();
    assert!(rust.is_empty(), "Rust frames on a parked fiber: {rust:?} in {:?}", r.frames);
}

/// Negative control: the same walk finds the Rust frame when a fiber is
/// parked from inside Rust (what the boundary rule forbids).
#[test]
fn the_frame_walk_finds_rust_on_a_fiber_parked_from_rust() {
    let r = run(14);
    assert_eq!(r.end, RunEnd::Returned);
    // Walked; then task 2 resumed, its Rust frames returned (prev = 1), and
    // it died from C. Its fiber waits on the pending-free list (1 live) and
    // is freed when the run ends (0 live), with no Rust frame left on it.
    assert_eq!(r.log, [1, 0x1401, 2, 1]);
    assert_eq!(r.live, 0);
    assert_walk_is_complete(&r);
    // Either the un_rs_ entry or the Rust function it tail-calls.
    assert!(r.frames.iter().any(|f| is_rust(f)), "no Rust frame found in {:?}", r.frames);
    assert!(r.frames.iter().any(|f| f.contains("ret_from_fork")), "walk stopped early: {:?}", r.frames);
}

#[test]
fn a_panicking_rust_import_on_a_fiber_ends_the_guest_and_a_reboot_works() {
    let r = run(15);
    assert_eq!(r.end, RunEnd::HostPanic);
    assert_eq!(r.log, [2], "the import returned once, then panicked; nothing after it ran");
    assert_eq!(r.live, 0, "every fiber released");
    assert_eq!(last_panic_message().as_deref(), Some("test import panicked on 13"));
    let again = run(13);
    assert_eq!(again.end, RunEnd::Returned, "a second boot in the same process works");
}

#[test]
fn a_panicking_rust_import_under_a_guarded_call_is_reported() {
    let mut v = 0;
    assert_eq!(RunEnd::from_code(unsafe { un_guest_test_guarded_import(13, &mut v) }), RunEnd::HostPanic);
    assert_eq!(RunEnd::from_code(unsafe { un_guest_test_guarded_import(41, &mut v) }), RunEnd::Returned);
    assert_eq!(v, 42);
}

/// A panic payload whose destructor panics again is contained too: still a
/// host panic, never an abort at the C boundary.
#[test]
fn a_panic_payload_that_panics_on_drop_is_a_host_panic() {
    let mut v = 0;
    assert_eq!(RunEnd::from_code(unsafe { un_guest_test_guarded_import(14, &mut v) }), RunEnd::HostPanic);
    assert_eq!(last_panic_message().as_deref(), Some("non-string panic payload"));
    assert_eq!(RunEnd::from_code(unsafe { un_guest_test_guarded_import(41, &mut v) }), RunEnd::Returned);
    assert_eq!(v, 42);
}

#[test]
fn a_rust_import_ends_the_guest_only_through_c() {
    let mut v = 0;
    // Reason 101 (unexpected import) asked for by Rust, transferred by C.
    assert_eq!(RunEnd::from_code(unsafe { un_guest_test_guarded_import(1101, &mut v) }), RunEnd::UnexpectedImport);
    // A Rust import may not claim UN_OK as an ending: reported as a host panic.
    assert_eq!(RunEnd::from_code(unsafe { un_guest_test_guarded_import(1000, &mut v) }), RunEnd::HostPanic);
    // proc_exit asked for by Rust: C records the exit code and ends the guest.
    assert_eq!(RunEnd::from_code(unsafe { un_guest_test_guarded_import(2007, &mut v) }), RunEnd::ProcExit);
    assert_eq!(unsafe { un_last_exit_code() }, 7);
}
