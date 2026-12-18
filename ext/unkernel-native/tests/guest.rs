//! Task 3.2 (wasm_switch_to, wasm_stack_drop) with a fake kernel in C
//! (c/un_guest_test.c), and the fiber part of task 2.3: one task parked
//! deep while another exhausts its stack, then a reboot.

use std::{ffi::CStr, ptr};
use unkernel_native::{RunEnd, ffi::*};

struct Run {
    end: RunEnd,
    log: Vec<u64>,
    live: usize,
    message: Option<String>,
}

fn run(scen: i32, smoke: *mut UnSmoke, stack: usize) -> Run {
    run_with(scen, smoke, stack, 32 << 10)
}

fn run_with(scen: i32, smoke: *mut UnSmoke, stack: usize, headroom: usize) -> Run {
    let mut log = [0u64; 64];
    let (mut n, mut live, mut msg) = (0usize, 0usize, ptr::null());
    let r = unsafe { un_guest_test_run(scen, smoke, stack, headroom, log.as_mut_ptr(), log.len(), &mut n, &mut live, &mut msg) };
    Run {
        end: RunEnd::from_code(r),
        log: log[..n].to_vec(),
        live,
        message: (!msg.is_null()).then(|| unsafe { CStr::from_ptr(msg) }.to_string_lossy().into_owned()),
    }
}

const STACK: usize = 256 << 10;
const BAD: u64 = 0xBAD;

#[test]
fn a_new_task_starts_in_ret_from_fork() {
    let r = run(1, ptr::null_mut(), STACK);
    assert_eq!(r.end, RunEnd::Returned);
    // boot marker, ret_from_fork(1, 2), boot's switch returns 2, two fibers live then.
    assert_eq!(r.log, [100, 1, 2, 2, 2]);
    assert_eq!(r.live, 0, "every fiber released when the guest ends");
}

#[test]
fn a_resumed_task_switch_returns_prev() {
    let r = run(2, ptr::null_mut(), STACK);
    assert_eq!(r.end, RunEnd::Returned);
    // 2 starts from 1; 3 starts from 2; 3 -> 1 (boot gets 3); 1 -> 2 (task 2 gets 1); 2 -> 1 (boot gets 2).
    assert_eq!(r.log, [0x2001, 0x3002, 3, 1, 2]);
    assert_eq!(r.live, 0);
}

#[test]
fn a_dead_task_is_freed_first_and_never_resumed() {
    let r = run(3, ptr::null_mut(), STACK);
    // In task 2: two fibers. Back in boot: task 2's stack already freed
    // (one fiber, nothing parked, its stack unmapped). Switching to it
    // later is a switch to an unknown task.
    assert_eq!(r.log, [2, 2, 1, 0, 1]);
    assert_eq!(r.end, RunEnd::Other(102));
    assert_eq!(r.message.as_deref(), Some("switch to unknown task"));
    assert_eq!(r.live, 0);
}

#[test]
fn a_new_task_replaces_a_stale_parked_fiber() {
    let r = run(4, ptr::null_mut(), STACK);
    assert_eq!(r.end, RunEnd::Returned);
    assert!(!r.log.contains(&BAD), "the stale fiber ran again: {:x?}", r.log);
    // first 2 runs; two fibers; second 2 runs with two fibers (the old one
    // freed); one parked. The old stack is unmapped (1), or its range was
    // reused by the new task's stack (0xEE), which also proves it was freed.
    assert_eq!(r.log[..5], [0xA1, 2, 0xA2, 2, 1]);
    assert!(r.log[5] == 1 || r.log[5] == 0xEE, "old stack still mapped: {:x?}", r.log);
    eprintln!("old stack {}", if r.log[5] == 0xEE { "range reused by the new task" } else { "unmapped" });
}

#[test]
fn an_unknown_task_ends_the_guest() {
    let r = run(5, ptr::null_mut(), STACK);
    assert_eq!(r.end, RunEnd::Other(102));
    assert_eq!(r.message.as_deref(), Some("switch to unknown task"));
    assert!(r.log.is_empty());
    assert_eq!(r.live, 0);
}

#[test]
fn a_switch_while_ending_goes_to_the_root() {
    let r = run(6, ptr::null_mut(), STACK);
    assert_eq!(r.end, RunEnd::Other(77));
    assert_eq!(r.log, [1]);
    assert_eq!(r.live, 0);
}

#[test]
fn ret_from_fork_returning_ends_the_guest() {
    let r = run(7, ptr::null_mut(), STACK);
    assert_eq!(r.end, RunEnd::Other(102));
    assert_eq!(r.message.as_deref(), Some("task returned from ret_from_fork"));
    assert!(r.log.is_empty());
}

#[test]
fn stack_drop_frees_a_parked_task() {
    let r = run(8, ptr::null_mut(), STACK);
    assert_eq!(r.end, RunEnd::Returned);
    assert_eq!(r.log, [1, 0, 1, 1]);
}

#[test]
fn ten_thousand_switch_round_trips() {
    let r = run(10, ptr::null_mut(), STACK);
    assert_eq!(r.end, RunEnd::Returned);
    assert_eq!(r.log, [10000]);
    assert_eq!(r.live, 0);
}

/// Task 2.3, second part: task 2 is parked about 600 KiB deep in C frames;
/// task 3 runs generated code that recurses without limit. Only task 3
/// traps (stack exhausted, through the normal path); the guest ends; a new
/// boot in the same process works.
#[test]
fn only_the_running_fiber_traps_and_a_reboot_works() {
    let mut smoke = ptr::null_mut();
    unsafe { un_smoke_new(&mut smoke) };
    let r = run(9, smoke, 1 << 20);
    assert_eq!(r.end, RunEnd::StackExhausted);
    assert_eq!(r.log, [1, 3], "task 2 parked deep, boot resumed, task 3 trapped");
    assert_eq!(r.live, 0);
    let depth = unsafe { un_smoke_peek32(smoke, 0) };
    eprintln!("task 3 reached recursion depth {depth} on a 1 MiB fiber stack before the check fired");
    assert!(depth > 1000);
    let again = run(1, ptr::null_mut(), STACK);
    assert_eq!(again.end, RunEnd::Returned);
    assert_eq!(again.log, [100, 1, 2, 2, 2]);
    unsafe { un_smoke_free(smoke) };
}

/// Task 2.3, Codex's case on PR #18: a large-frame caller at the threshold
/// enters a large-frame callee. With the sp-based check, the headroom only
/// needs one pre-check frame (6 KiB here) plus the trap path, so 8 KiB is
/// enough: the guest traps "stack exhausted" before the guard page.
#[test]
fn large_frames_at_the_threshold_trap_before_the_guard_page() {
    let r = run_with(11, ptr::null_mut(), 256 << 10, 8 << 10);
    assert_eq!(r.end, RunEnd::StackExhausted);
    assert_eq!(r.log.len(), 2, "{:x?}", r.log);
    let (depth, above_guard) = (r.log[0], r.log[1] as i64);
    // The process is still alive, so nothing touched the guard page: the
    // trapping callee's frame and the trap path fit in the headroom. The
    // logged distance is the lowest frame that passed its check.
    eprintln!("6 KiB frames: depth {depth}; lowest frame that passed its check was {above_guard} bytes above the guard page (8 KiB headroom)");
    assert!(depth > 10);
    assert!(above_guard > 0);
}

/// agy's review of PR #20: 100,000 distinct task IDs created, parked and
/// dropped leave a tombstone each; the parked-task map rehashes before live
/// entries plus tombstones pass half the table, and does not grow.
#[test]
fn tombstones_never_fill_the_parked_task_map() {
    let r = run(12, ptr::null_mut(), 64 << 10);
    assert_eq!(r.end, RunEnd::Returned);
    assert_eq!(r.log.len(), 3, "{:x?}", r.log);
    assert_eq!(r.log[0], 0, "live entries + tombstones exceeded half the table");
    assert!(r.log[1] <= 64, "the map grew to {} slots for at most 2 parked tasks", r.log[1]);
    assert_eq!(r.log[2], 1, "only the boot fiber is left");
    assert_eq!(r.live, 0);
}
