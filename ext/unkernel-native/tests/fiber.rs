//! Task 3.1: the fiber layer on macOS arm64 (guard-paged stacks, aarch64
//! switch). Each test that measures RSS runs in its own process
//! (`cargo test` runs tests on threads; RSS is per process), so keep the
//! RSS checks in this one file and run it with `--test-threads=1`.

use unkernel_native::ffi::*;

const STACK: usize = 256 << 10;

#[test]
fn create_and_switch() {
    let n = unsafe { un_fiber_test_pingpong(3, STACK) };
    assert_eq!(n, 3, "the fiber ran three times on its own stack");
}

#[test]
fn callee_saved_registers_survive_a_switch() {
    let bad = unsafe { un_fiber_test_registers(1000) };
    assert_eq!(bad, 0, "register {bad} changed (19-28: x, 108-115: d8-d15)");
}

#[test]
fn a_dead_fiber_is_freed_from_another_stack() {
    assert_eq!(unsafe { un_fiber_test_free_dead() }, 1);
}

#[test]
fn stacks_are_guarded_and_never_executable() {
    let p = unsafe { un_fiber_test_protections() };
    assert!(p >= 0);
    let (guard, lo, hi) = (p & 0xff, (p >> 8) & 0xff, (p >> 16) & 0xff);
    const R: i32 = 1;
    const W: i32 = 2;
    const X: i32 = 4;
    assert_eq!(guard, 0, "guard page is PROT_NONE");
    assert_eq!(lo, R | W, "lowest stack page is read/write only");
    assert_eq!(hi, R | W, "highest stack page is read/write only");
    assert_eq!((lo | hi) & X, 0);
}

#[test]
fn ten_thousand_switches_and_fibers_keep_rss_stable() {
    // Warm up, then measure.
    unsafe {
        un_fiber_test_pingpong(1000, STACK);
        un_fiber_test_churn(100, STACK);
    }
    let before = unsafe { un_test_rss() };
    let switches = unsafe { un_fiber_test_pingpong(10_000, STACK) };
    let after_switches = unsafe { un_test_rss() };
    let churned = unsafe { un_fiber_test_churn(10_000, STACK) };
    let after_churn = unsafe { un_test_rss() };
    assert_eq!(switches, 10_000);
    assert_eq!(churned, 10_000);
    eprintln!(
        "RSS before {} KiB; after 10,000 switches {} KiB; after creating, running and freeing 10,000 fibers {} KiB",
        before >> 10,
        after_switches >> 10,
        after_churn >> 10
    );
    // 10,000 leaked 256 KiB stacks, even touching one page each, would add
    // at least 10,000 * 16 KiB = 156 MiB. Allow 2 MiB of allocator noise.
    let limit = before + (2 << 20);
    assert!(after_switches <= limit, "RSS grew by {} KiB over switches", (after_switches - before) >> 10);
    assert!(after_churn <= limit, "RSS grew by {} KiB over fiber churn", (after_churn - before) >> 10);
}
