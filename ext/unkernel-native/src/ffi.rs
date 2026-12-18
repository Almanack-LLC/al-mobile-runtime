//! Raw bindings to the C layer (c/un_host.h, c/un_smoke.c).

use std::ffi::{c_char, c_int};

#[repr(C)]
pub struct UnSmoke {
    _private: [u8; 0],
}

#[repr(C)]
pub struct UnKernel {
    _private: [u8; 0],
}

pub const OP_CALL: c_int = 0;
pub const OP_LOAD: c_int = 1;
pub const OP_STORE: c_int = 2;
pub const OP_PAIRSUM: c_int = 3;
pub const OP_BOOM: c_int = 4;
pub const OP_RECURSE: c_int = 5;

unsafe extern "C" {
    pub fn un_last_unexpected_import() -> *const c_char;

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
}
