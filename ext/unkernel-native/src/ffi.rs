//! Raw bindings to the C layer (c/un_host.h, c/un_smoke.c).

use std::ffi::{c_char, c_int, c_void};

#[repr(C)]
pub struct UnSmoke {
    _private: [u8; 0],
}

#[repr(C)]
pub struct UnKernel {
    _private: [u8; 0],
}

#[repr(C)]
pub struct UnWaitState {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct UnWaitStats {
    pub idles: u64,
    pub yields: u64,
    pub io_drained: u64,
    pub wakeups_drained: u64,
}

pub const OP_CALL: c_int = 0;
pub const OP_LOAD: c_int = 1;
pub const OP_STORE: c_int = 2;
pub const OP_PAIRSUM: c_int = 3;
pub const OP_BOOM: c_int = 4;
pub const OP_RECURSE: c_int = 5;

unsafe extern "C" {
    pub fn un_last_unexpected_import() -> *const c_char;
    pub fn un_last_exit_code() -> u32;

    pub fn un_smoke_new(out: *mut *mut UnSmoke) -> c_int;
    pub fn un_smoke_free(s: *mut UnSmoke);
    pub fn un_smoke_peek32(s: *mut UnSmoke, addr: u32) -> u32;
    pub fn un_smoke_poke32(s: *mut UnSmoke, addr: u32, v: u32);
    pub fn un_smoke_op(s: *mut UnSmoke, op: c_int, a: u32, b: u32, result: *mut u64) -> c_int;
    pub fn un_smoke_recurse_bounded(s: *mut UnSmoke, stack_size: usize, headroom: usize, depth: *mut u32) -> c_int;

    pub fn un_kernel_new(pages: u32, out: *mut *mut UnKernel) -> c_int;
    pub fn un_kernel_free(k: *mut UnKernel);
    pub fn un_kernel_abi_version(k: *mut UnKernel) -> u32;
    pub fn un_kernel_table_size(k: *mut UnKernel) -> u32;
    pub fn un_kernel_banner(k: *mut UnKernel, buf: *mut c_char, n: usize) -> usize;
    pub fn un_kernel_memory(k: *mut UnKernel, size: *mut u64) -> *mut u8;
    pub fn un_kernel_run_start(k: *mut UnKernel) -> c_int;

    pub fn un_wait_new() -> *mut UnWaitState;
    pub fn un_wait_free(st: *mut UnWaitState);
    pub fn un_wait_set_drain_cb(st: *mut UnWaitState, cb: Option<unsafe extern "C" fn(*mut c_void)>, ctx: *mut c_void);
    pub fn un_wait_post_io(st: *mut UnWaitState);
    pub fn un_wait_post_wakeup(st: *mut UnWaitState);
    pub fn un_wait_set_stdin_queued(st: *mut UnWaitState, bytes: usize);
    pub fn un_wait_request_end(st: *mut UnWaitState, reason: c_int);
    pub fn un_wait_stats(st: *mut UnWaitState) -> UnWaitStats;
    pub fn un_wait_has_exited(st: *mut UnWaitState) -> c_int;
    pub fn un_wait_exit_code(st: *mut UnWaitState) -> u32;
    pub fn un_poll_oneoff(
        st: *mut UnWaitState,
        mem: *mut u8,
        mem_size: usize,
        inp: u32,
        out: u32,
        nsubs: u32,
        nevents: u32,
    ) -> u32;
    pub fn un_sched_yield(st: *mut UnWaitState) -> u32;
    pub fn un_test_guarded_proc_exit(st: *mut UnWaitState, code: u32, after_reached: *mut c_int) -> c_int;
    pub fn un_test_guarded_poll_oneoff(
        st: *mut UnWaitState,
        mem: *mut u8,
        mem_size: usize,
        inp: u32,
        out: u32,
        nsubs: u32,
        nevents: u32,
        wasi_rc: *mut u32,
        after_reached: *mut c_int,
    ) -> c_int;
    pub fn un_test_guarded_sched_yield(
        st: *mut UnWaitState,
        wasi_rc: *mut u32,
        after_reached: *mut c_int,
    ) -> c_int;
    pub fn un_monotonic_ns() -> u64;
    pub fn un_realtime_ns() -> u64;
    pub fn un_thread_cpu_ns() -> u64;
}

// Fiber layer test harness (c/un_fiber_test.c, task 3.1).
unsafe extern "C" {
    pub fn un_test_rss() -> u64;
    pub fn un_fiber_test_pingpong(rounds: u64, stack_size: usize) -> i64;
    pub fn un_fiber_test_churn(count: u64, stack_size: usize) -> u64;
    pub fn un_fiber_test_registers(rounds: c_int) -> c_int;
    pub fn un_fiber_test_free_dead() -> c_int;
    pub fn un_fiber_test_protections() -> c_int;
}

// Task-switching test harness (c/un_guest_test.c, task 3.2).
unsafe extern "C" {
    pub fn un_guest_test_run(
        scen: c_int,
        smoke: *mut UnSmoke,
        stack_size: usize,
        headroom: usize,
        log: *mut u64,
        n: usize,
        nlog: *mut usize,
        live: *mut usize,
        message: *mut *const c_char,
    ) -> c_int;

    // Task 2.4 (c/un_guest_test.c).
    pub fn un_guest_test_backtrace(out: *mut usize, max: usize, complete: *mut c_int) -> usize;
    pub fn un_guest_test_guarded_import(x: u64, value: *mut u64) -> c_int;

    // Task 3.4 (c/un_guest_test.c).
    pub fn un_guest_test_set_fault(fault: c_int, a: u32, b: u32);
    pub fn un_guest_test_set_kernel(k: *mut UnKernel);
}

// Bundled boot assets and override rules (c/un_boot_assets.{h,c}, task 4.6).
pub const UN_INITRD_BUNDLED: c_int = 0;
pub const UN_INITRD_NONE: c_int = 1;
pub const UN_INITRD_CUSTOM: c_int = 2;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct UnBootOverrides {
    pub initrd_mode: c_int,
    pub initrd_data: *const u8,
    pub initrd_len: usize,
    pub cmdline: *const c_char,
    pub has_disks: c_int,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct UnBootConfig {
    pub initrd_data: *const u8,
    pub initrd_len: usize,
    pub cmdline: *const c_char,
    pub cmdline_len: usize,
    pub using_bundled_initrd: c_int,
    pub using_bundled_cmdline: c_int,
}

unsafe extern "C" {
    pub fn un_bundled_initrd(len: *mut usize) -> *const u8;
    pub fn un_bundled_cmdline(len: *mut usize) -> *const c_char;
    pub fn un_boot_resolve(overrides: *const UnBootOverrides, out: *mut UnBootConfig);
}

// Block devices (c/un_block.{h,c}, task 4.2).
#[repr(C)]
pub struct UnBlock {
    _private: [u8; 0],
}

unsafe extern "C" {
    pub fn un_block_new() -> *mut UnBlock;
    pub fn un_block_free(b: *mut UnBlock);
    pub fn un_block_add_distro(b: *mut UnBlock, path: *const c_char) -> c_int;
    pub fn un_block_add_overlay(b: *mut UnBlock, path: *const c_char) -> c_int;
    pub fn un_block_info(b: *mut UnBlock, mem: *mut u8, mem_size: usize, dev: u32, info: u64) -> i32;
    pub fn un_block_submit(b: *mut UnBlock, mem: *mut u8, mem_size: usize, req: u64) -> i32;
    pub fn un_block_reap(b: *mut UnBlock) -> u64;
    pub fn un_block_overlay_blocks(b: *const UnBlock, dev: u32) -> usize;
}
