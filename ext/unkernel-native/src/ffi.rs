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
    pub fn un_wait_set_timer_cb(
        st: *mut UnWaitState,
        next_fn: Option<unsafe extern "C" fn(*mut c_void) -> u64>,
        tick_fn: Option<unsafe extern "C" fn(*mut c_void, u64) -> c_int>,
        ctx: *mut c_void,
    );
    pub fn un_wait_post_timer_update(st: *mut UnWaitState);
    pub fn un_wait_current(st: *mut UnWaitState, out: *mut UnWaitRecord);
    pub fn un_wait_watch(st: *mut UnWaitState, id: u64) -> c_int;
    pub fn un_wait_watched(st: *mut UnWaitState, id: u64, out: *mut UnWaitRecord) -> c_int;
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

// Standalone WASI + console module (c/un_wasi.{h,c}, task 4.1).
#[repr(C)]
pub struct UnWasi {
    _private: [u8; 0],
}

unsafe extern "C" {
    pub fn un_wasi_new(cmdline: *const c_char, wait: *mut UnWaitState) -> *mut UnWasi;
    pub fn un_wasi_free(w: *mut UnWasi);
    pub fn un_wasi_add_file(w: *mut UnWasi, name: *const c_char, data: *const u8, len: usize) -> c_int;
    pub fn un_wasi_push_stdin(w: *mut UnWasi, data: *const u8, len: usize) -> c_int;
    pub fn un_wasi_stdin_queued(w: *mut UnWasi) -> usize;
    pub fn un_wasi_take_console_out(w: *mut UnWasi, dst: *mut u8, cap: usize) -> usize;
    pub fn un_wasi_stderr_copy(w: *mut UnWasi, dst: *mut c_char, cap: usize) -> usize;
    pub fn un_wasi_set_console_size(w: *mut UnWasi, cols: u32, rows: u32);
    pub fn un_wasi_console_size(w: *mut UnWasi) -> u32;

    pub fn un_wasi_args_sizes_get(w: *mut UnWasi, mem: *mut u8, mem_size: usize, argc_ptr: u32, size_ptr: u32) -> u32;
    pub fn un_wasi_args_get(w: *mut UnWasi, mem: *mut u8, mem_size: usize, argv_ptr: u32, buf_ptr: u32) -> u32;
    pub fn un_wasi_clock_time_get(
        w: *mut UnWasi,
        mem: *mut u8,
        mem_size: usize,
        id: u32,
        precision: u64,
        time_ptr: u32,
    ) -> u32;
    pub fn un_wasi_random_get(mem: *mut u8, mem_size: usize, buf_ptr: u32, len: u32) -> u32;
    pub fn un_wasi_fd_write(
        w: *mut UnWasi,
        mem: *mut u8,
        mem_size: usize,
        fd: u32,
        iovs: u32,
        n: u32,
        nwritten_ptr: u32,
    ) -> u32;
    pub fn un_wasi_fd_read(
        w: *mut UnWasi,
        mem: *mut u8,
        mem_size: usize,
        fd: u32,
        iovs: u32,
        n: u32,
        nread_ptr: u32,
    ) -> u32;
    pub fn un_wasi_fd_close(w: *mut UnWasi, fd: u32) -> u32;
    pub fn un_wasi_fd_filestat_get(w: *mut UnWasi, mem: *mut u8, mem_size: usize, fd: u32, buf_ptr: u32) -> u32;
    pub fn un_wasi_fd_prestat_get(w: *mut UnWasi, mem: *mut u8, mem_size: usize, fd: u32, buf_ptr: u32) -> u32;
    pub fn un_wasi_fd_prestat_dir_name(
        w: *mut UnWasi,
        mem: *mut u8,
        mem_size: usize,
        fd: u32,
        path_ptr: u32,
        len: u32,
    ) -> u32;
    pub fn un_wasi_path_open(
        w: *mut UnWasi,
        mem: *mut u8,
        mem_size: usize,
        dirfd: u32,
        dirflags: u32,
        path_ptr: u32,
        path_len: u32,
        oflags: u32,
        rights_base: u64,
        rights_inheriting: u64,
        fdflags: u32,
        opened_ptr: u32,
    ) -> u32;
}

// Standalone serial device module (c/un_serial.{h,c}, task 4.1 follow-up).
#[repr(C)]
pub struct UnSerial {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct UnSerialMsg {
    pub op: c_int,
    pub port: u32,
    pub generation: u32,
    pub baud: u32,
    pub cfg: u32,
    pub signals: u32,
    pub ports: u32,
    pub data: *const u8,
    pub len: usize,
}

unsafe extern "C" {
    pub fn un_serial_new(
        nports: u32,
        raise_fn: Option<unsafe extern "C" fn(*mut c_void)>,
        raise_ctx: *mut c_void,
        send_fn: Option<unsafe extern "C" fn(*mut c_void, *const UnSerialMsg)>,
        send_ctx: *mut c_void,
    ) -> *mut UnSerial;
    pub fn un_serial_free(s: *mut UnSerial);
    pub fn un_serial_host_attached(s: *mut UnSerial, port: u32, on: c_int);
    pub fn un_serial_host_levels(s: *mut UnSerial, port: u32, levels: u32);
    pub fn un_serial_host_rx(s: *mut UnSerial, port: u32, generation: u32, data: *const u8, len: usize) -> c_int;
    pub fn un_serial_host_written(s: *mut UnSerial, port: u32, generation: u32, n: usize);
    pub fn un_serial_host_event(s: *mut UnSerial, port: u32, generation: u32, bits: u32);
    pub fn un_serial_init(s: *mut UnSerial) -> i32;
    pub fn un_serial_open(s: *mut UnSerial, port: u32) -> i32;
    pub fn un_serial_close(s: *mut UnSerial, port: u32);
    pub fn un_serial_config(s: *mut UnSerial, port: u32, baud: u32, cfg: u32);
    pub fn un_serial_write(s: *mut UnSerial, mem: *mut u8, mem_size: usize, port: u32, buf: u64, len: i32) -> i32;
    pub fn un_serial_read(s: *mut UnSerial, mem: *mut u8, mem_size: usize, port: u32, buf: u64, max: i32) -> i32;
    pub fn un_serial_set_signals(s: *mut UnSerial, port: u32, signals: u32);
    pub fn un_serial_status(s: *mut UnSerial, port: u32) -> u32;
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

// Absent/disabled device kernel imports (c/un_absent.{h,c}, task 4.4).
unsafe extern "C" {
    // fb (3)
    pub fn un_absent_wasm_driver_fb_init(instance: *mut c_void) -> u64;
    pub fn un_absent_wasm_driver_fb_mode(instance: *mut c_void) -> u32;
    pub fn un_absent_wasm_driver_fb_attach(
        instance: *mut c_void,
        pixels: u64,
        width: u32,
        height: u32,
        stride: u32,
        format: u32,
    ) -> u32;

    // usb (7)
    pub fn un_absent_wasm_driver_usb_init(instance: *mut c_void) -> u32;
    pub fn un_absent_wasm_driver_usb_port(instance: *mut c_void, slot: u32) -> u32;
    pub fn un_absent_wasm_driver_usb_cancel(instance: *mut c_void, id: u32);
    pub fn un_absent_wasm_driver_usb_port_op(instance: *mut c_void, slot: u32, op: u32) -> u32;
    pub fn un_absent_wasm_driver_usb_reap(instance: *mut c_void, ptr: u64, max: u32) -> u32;
    pub fn un_absent_wasm_driver_usb_changed(instance: *mut c_void) -> u32;
    pub fn un_absent_wasm_driver_usb_submit(instance: *mut c_void, ptr: u64) -> u32;

    // input (3)
    pub fn un_absent_wasm_driver_input_init(instance: *mut c_void) -> u64;
    pub fn un_absent_wasm_driver_input_read(instance: *mut c_void, buf: u64, max: u64) -> u64;
    pub fn un_absent_wasm_driver_input_state(instance: *mut c_void, mask: u32);

    // camera (3)
    pub fn un_absent_wasm_driver_camera_init(instance: *mut c_void) -> u64;
    pub fn un_absent_wasm_driver_camera_frame(
        instance: *mut c_void,
        buf: u64,
        bytes: u64,
        idp: u64,
        chunkp: u64,
    ) -> u64;
    pub fn un_absent_wasm_driver_camera_stream(
        instance: *mut c_void,
        fourcc: u32,
        width: u32,
        height: u32,
        num: u32,
        den: u32,
        bitrate: u32,
        gop: u32,
    );

    // bt (8)
    pub fn un_absent_wasm_driver_bt_init(instance: *mut c_void) -> u32;
    pub fn un_absent_wasm_driver_bt_status(instance: *mut c_void) -> u32;
    pub fn un_absent_wasm_driver_bt_info(instance: *mut c_void, id: u32) -> u32;
    pub fn un_absent_wasm_driver_bt_rx_len(instance: *mut c_void, id: u32) -> u32;
    pub fn un_absent_wasm_driver_bt_recv(instance: *mut c_void, id: u32, buf: u64, max: u32) -> u32;
    pub fn un_absent_wasm_driver_bt_open(instance: *mut c_void, id: u32) -> u32;
    pub fn un_absent_wasm_driver_bt_close(instance: *mut c_void, id: u32);
    pub fn un_absent_wasm_driver_bt_send(instance: *mut c_void, id: u32, buf: u64, len: u32) -> u32;

    // sound (5)
    pub fn un_absent_wasm_driver_sound_init(instance: *mut c_void) -> u64;
    pub fn un_absent_wasm_driver_sound_capture_event(
        instance: *mut c_void,
        event: u32,
        rate: u32,
        channels: u32,
        format: u32,
    );
    pub fn un_absent_wasm_driver_sound_event(
        instance: *mut c_void,
        event: u32,
        rate: u32,
        channels: u32,
        format: u32,
    );
    pub fn un_absent_wasm_driver_sound_read(instance: *mut c_void, buf: u64, bytes: u64) -> u64;
    pub fn un_absent_wasm_driver_sound_write(instance: *mut c_void, buf: u64, bytes: u64) -> u64;

    // shm (5)
    pub fn un_absent_wasm_driver_shm_init(instance: *mut c_void, req_size: u32) -> u32;
    pub fn un_absent_wasm_driver_shm_request(instance: *mut c_void, buf: u64, max: u32) -> u32;
    pub fn un_absent_wasm_driver_shm_reply(instance: *mut c_void, tag: u32, result: u32);
    pub fn un_absent_wasm_driver_shm_detach(instance: *mut c_void, id: u32);
    pub fn un_absent_wasm_driver_shm_attach(
        instance: *mut c_void,
        id: u32,
        flags: u32,
        generation: u32,
        size: u64,
        pages: u64,
        npages: u32,
    );

    // net (4)
    pub fn un_absent_wasm_driver_net_init(instance: *mut c_void, mac: u64) -> u64;
    pub fn un_absent_wasm_driver_net_rx_len(instance: *mut c_void) -> u64;
    pub fn un_absent_wasm_driver_net_recv(instance: *mut c_void, buf: u64, max: u64) -> u64;
    pub fn un_absent_wasm_driver_net_send(instance: *mut c_void, buf: u64, len: u64) -> u64;

    // vsock (5)
    pub fn un_absent_wasm_driver_vsock_init(instance: *mut c_void, guest_cid: u32, rx_max: u32) -> u32;
    pub fn un_absent_wasm_driver_vsock_send(instance: *mut c_void, hdr: u64, data: u64, len: u32) -> u32;
    pub fn un_absent_wasm_driver_vsock_rx_len(instance: *mut c_void) -> u32;
    pub fn un_absent_wasm_driver_vsock_recv(instance: *mut c_void, buf: u64, max: u32) -> u32;
    pub fn un_absent_wasm_driver_vsock_keep(instance: *mut c_void, guest_port: u32, host_port: u32) -> u32;

    // virtio (9)
    pub fn un_absent_wasm_driver_virtio_init(instance: *mut c_void, index: u32) -> u32;
    pub fn un_absent_wasm_driver_virtio_features(instance: *mut c_void, dev: u32) -> u64;
    pub fn un_absent_wasm_driver_virtio_set_features(instance: *mut c_void, dev: u32, features: u64) -> u32;
    pub fn un_absent_wasm_driver_virtio_config(
        instance: *mut c_void,
        dev: u32,
        offset: u32,
        buf: u64,
        len: u32,
        write: u32,
    );
    pub fn un_absent_wasm_driver_virtio_status(instance: *mut c_void, dev: u32, status: u32);
    pub fn un_absent_wasm_driver_virtio_queue_max(instance: *mut c_void, dev: u32, index: u32) -> u32;
    pub fn un_absent_wasm_driver_virtio_queue_set(
        instance: *mut c_void,
        dev: u32,
        index: u32,
        num: u32,
        desc: u64,
        avail: u64,
        used: u64,
    ) -> u32;
    pub fn un_absent_wasm_driver_virtio_interrupt(instance: *mut c_void, dev: u32) -> u32;
    pub fn un_absent_wasm_driver_virtio_notify(instance: *mut c_void, dev: u32, index: u32);

    // JIT off (3)
    pub fn un_absent_kw_host_jit_caps(instance: *mut c_void) -> u32;
    pub fn un_absent_kw_host_jit_free(instance: *mut c_void, slot: u32);
    pub fn un_absent_kw_host_jit_compile(
        instance: *mut c_void,
        ptr: u64,
        len: u64,
        slot: u32,
        flags: u32,
    ) -> u32;
}

// The kernel runner (c/un_kernel.h).
pub const UN_HOST_STOP: c_int = 105;
pub const UN_IRQ_CONSOLE: u32 = 2;
pub const UN_IRQ_SERIAL: u32 = 1 << 12;
pub const UN_END_HALT: c_int = 1;
pub const UN_END_PANIC: c_int = 2;
pub const UN_END_TRAP: c_int = 3;
pub const UN_END_FATAL: c_int = 4;
pub const UN_END_STOPPED: c_int = 5;

#[repr(C)]
pub struct UnKernelConfig {
    pub memory_mib: u32,
    pub distro_path: *const c_char,
    pub overlay_path: *const c_char,
    pub boot: *const UnBootOverrides,
    pub stack_size: usize,
    pub headroom: usize,
    pub cols: u32,
    pub rows: u32,
    pub no_vsock: c_int,
}

#[repr(C)]
pub struct UnKernelResult {
    pub reason: c_int,
    pub kind: c_int,
    pub exit_code: u32,
    pub message: [c_char; 1024],
}

unsafe extern "C" {
    pub fn un_kernel_create(cfg: *const UnKernelConfig, err: *mut c_char, err_len: usize) -> *mut UnKernel;
    pub fn un_kernel_boot(k: *mut UnKernel, result: *mut UnKernelResult) -> c_int;
    pub fn un_kernel_push_stdin(k: *mut UnKernel, data: *const u8, len: usize) -> c_int;
    pub fn un_kernel_take_console(k: *mut UnKernel, dst: *mut u8, cap: usize) -> usize;
    pub fn un_kernel_set_console_size(k: *mut UnKernel, cols: u32, rows: u32);
    pub fn un_kernel_request_end(k: *mut UnKernel);
    pub fn un_kernel_raise(k: *mut UnKernel, mask: u32);
    pub fn un_kernel_vsock(k: *mut UnKernel) -> *mut UnVsock;
    pub fn un_kernel_irq_word(k: *mut UnKernel) -> u32;
}

// Kernel runner tests (c/un_kernel_test.c).
unsafe extern "C" {
    pub fn un_kernel_test_run(
        scen: c_int,
        cfg: *const UnKernelConfig,
        log: *mut u64,
        n: usize,
        nlog: *mut usize,
        result: *mut UnKernelResult,
        after: *mut u32,
    ) -> c_int;
}

// Idle-wait diagnostics (c/un_wait.{h,c}, task 4.5).
pub const UN_WAKE_NONE: c_int = 0;
pub const UN_WAKE_DEADLINE: c_int = 1;
pub const UN_WAKE_HOST_INPUT: c_int = 2;
pub const UN_WAKE_IO: c_int = 3;
pub const UN_WAKE_STOP: c_int = 4;
pub const UN_WAKE_HOST: c_int = 5;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct UnWaitRecord {
    pub id: u64,
    pub deadline_ns: u64,
    pub started_ns: u64,
    pub ended_ns: u64,
    pub cause: c_int,
}

// C-ABI app API (c/un_app.{h,c}, design D9, task 4.5).
#[repr(C)]
pub struct UnApp {
    _private: [u8; 0],
}

pub const UN_APP_OK: c_int = 0;
pub const UN_APP_EIO: c_int = -5;
pub const UN_APP_ENODEV: c_int = -19;
pub const UN_APP_EINVAL: c_int = -22;
pub const UN_APP_EPIPE: c_int = -32;
pub const UN_APP_EPROTO: c_int = -71;
pub const UN_APP_EUNSUPPORTED: c_int = -95;
pub const UN_APP_ECONNABORTED: c_int = -103;
pub const UN_APP_ECONNRESET: c_int = -104;
pub const UN_APP_ETIMEDOUT: c_int = -110;
pub const UN_APP_ECONNREFUSED: c_int = -111;
pub const UN_APP_EREMOTE: c_int = -121;

pub const UN_APP_EV_NONE: c_int = 0;
pub const UN_APP_EV_CONSOLE: c_int = 1;
pub const UN_APP_EV_EXIT: c_int = 2;

pub const UN_SPAWN_PTY: c_int = 0;
pub const UN_SPAWN_PIPES: c_int = 1;

pub const UN_PROC_EV_NONE: c_int = 0;
pub const UN_PROC_EV_STDOUT: c_int = 1;
pub const UN_PROC_EV_STDERR: c_int = 2;
pub const UN_PROC_EV_EXIT: c_int = 3;

pub const UN_PROC_END_EXIT: c_int = 1;
pub const UN_PROC_END_SIGNAL: c_int = 2;
pub const UN_PROC_END_LOST: c_int = 3;
pub const UN_PROC_END_ERROR: c_int = 4;

#[repr(C)]
pub struct UnAppProc {
    _private: [u8; 0],
}

#[repr(C)]
pub struct UnAppSpawnConfig {
    pub file: *const c_char,
    pub args: *const *const c_char,
    pub argc: usize,
    pub env: *const *const c_char,
    pub envc: usize,
    pub cwd: *const c_char,
    pub user: *const c_char,
    pub term: *const c_char,
    pub mode: c_int,
    pub cols: u16,
    pub rows: u16,
    pub timeout_ms: c_int,
}

#[repr(C)]
pub struct UnAppProcEvent {
    pub type_: c_int,
    pub len: usize,
    pub end_kind: c_int,
    pub exit_code: c_int,
    pub signal: c_int,
    pub core_dumped: c_int,
    pub status: c_int,
    pub message: [c_char; 256],
}

#[repr(C)]
pub struct UnAppConfig {
    pub kernel: UnKernelConfig,
    pub jit: c_int,
    pub on_end: Option<unsafe extern "C" fn(*mut c_void)>,
    pub on_end_ctx: *mut c_void,
    pub on_diag: Option<unsafe extern "C" fn(*mut c_void, *const c_char)>,
    pub on_diag_ctx: *mut c_void,
}

#[repr(C)]
pub struct UnAppEvent {
    pub type_: c_int,
    pub len: usize,
    pub exit: UnKernelResult,
    pub status: c_int,
}

unsafe extern "C" {
    pub fn un_app_boot(cfg: *const UnAppConfig, err: *mut c_char, err_len: usize) -> *mut UnApp;
    pub fn un_app_write(a: *mut UnApp, data: *const u8, len: usize) -> c_int;
    pub fn un_app_resize(a: *mut UnApp, cols: u32, rows: u32) -> c_int;
    pub fn un_app_read(
        a: *mut UnApp,
        buf: *mut u8,
        cap: usize,
        timeout_ms: c_int,
        ev: *mut UnAppEvent,
    ) -> c_int;
    pub fn un_app_ended(a: *mut UnApp, result: *mut UnKernelResult) -> c_int;
    pub fn un_app_stop(a: *mut UnApp);
    pub fn un_app_poweroff(a: *mut UnApp, timeout_ms: c_int) -> c_int;
    pub fn un_app_set_jit(a: *mut UnApp, on: c_int) -> c_int;
    pub fn un_app_free(a: *mut UnApp);

    pub fn un_app_spawn(
        a: *mut UnApp,
        cfg: *const UnAppSpawnConfig,
        out_rc: *mut c_int,
        err: *mut c_char,
        err_len: usize,
    ) -> *mut UnAppProc;
    pub fn un_app_proc_pid(p: *const UnAppProc) -> u32;
    pub fn un_app_proc_write(
        p: *mut UnAppProc,
        data: *const u8,
        len: usize,
        timeout_ms: c_int,
        written: *mut usize,
    ) -> c_int;
    pub fn un_app_proc_close_stdin(p: *mut UnAppProc) -> c_int;
    pub fn un_app_proc_resize(p: *mut UnAppProc, cols: u16, rows: u16) -> c_int;
    pub fn un_app_proc_kill(p: *mut UnAppProc, signal_name: *const c_char, timeout_ms: c_int) -> c_int;
    pub fn un_app_proc_cancel(p: *mut UnAppProc);
    pub fn un_app_proc_read(
        p: *mut UnAppProc,
        buf: *mut u8,
        cap: usize,
        timeout_ms: c_int,
        ev: *mut UnAppProcEvent,
    ) -> c_int;
    pub fn un_app_proc_free(p: *mut UnAppProc);

    pub fn un_kwtty_open(
        vsock: *mut UnVsock,
        cfg: *const UnAppSpawnConfig,
        on_diag: Option<unsafe extern "C" fn(*mut c_void, *const c_char)>,
        on_diag_ctx: *mut c_void,
        out_rc: *mut c_int,
        err: *mut c_char,
        err_len: usize,
    ) -> *mut UnAppProc;

    pub fn un_app_wait_current(a: *mut UnApp, out: *mut UnWaitRecord);
    pub fn un_app_wait_watch(a: *mut UnApp, id: u64) -> c_int;
    pub fn un_app_wait_watched(a: *mut UnApp, id: u64, out: *mut UnWaitRecord) -> c_int;
}

#[cfg(feature = "test-hooks")]
unsafe extern "C" {
    pub fn un_app_test_set_wait_hook(
        a: *mut UnApp,
        hook: Option<unsafe extern "C" fn(*mut c_void)>,
        ctx: *mut c_void,
    );
    pub fn un_app_test_push_console(a: *mut UnApp, data: *const u8, len: usize) -> c_int;
    pub fn un_vsock_test_set_raise_hook(
        v: *mut UnVsock,
        hook: Option<unsafe extern "C" fn(*mut c_void)>,
        ctx: *mut c_void,
    );
}

// Virtio-vsock transport (c/un_vsock.{h,c}, task 4.3).
pub const UN_VSOCK_HOST_CID: u64 = 2;
pub const UN_VSOCK_GUEST_CID: u64 = 3;
pub const UN_VSOCK_HEADER_SIZE: usize = 44;
pub const UN_VSOCK_TYPE_STREAM: u16 = 1;

pub const UN_VSOCK_OP_REQUEST: u16 = 1;
pub const UN_VSOCK_OP_RESPONSE: u16 = 2;
pub const UN_VSOCK_OP_RST: u16 = 3;
pub const UN_VSOCK_OP_SHUTDOWN: u16 = 4;
pub const UN_VSOCK_OP_RW: u16 = 5;
pub const UN_VSOCK_OP_CREDIT_UPDATE: u16 = 6;
pub const UN_VSOCK_OP_CREDIT_REQUEST: u16 = 7;

pub const UN_VSOCK_SHUT_RCV: u32 = 1;
pub const UN_VSOCK_SHUT_SEND: u32 = 2;

pub const UN_VSOCK_OK: c_int = 0;
pub const UN_VSOCK_EIO: c_int = -5;
pub const UN_VSOCK_ENODEV: c_int = -19;
pub const UN_VSOCK_EINVAL: c_int = -22;
pub const UN_VSOCK_EPIPE: c_int = -32;
pub const UN_VSOCK_ECONNABORTED: c_int = -103;
pub const UN_VSOCK_ECONNRESET: c_int = -104;
pub const UN_VSOCK_ETIMEDOUT: c_int = -110;
pub const UN_VSOCK_ECONNREFUSED: c_int = -111;

#[repr(C)]
pub struct UnVsock {
    _private: [u8; 0],
}

#[repr(C)]
pub struct UnVsockConn {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct UnVsockStats {
    pub from_guest: u64,
    pub from_guest_bytes: u64,
    pub to_guest: u64,
    pub to_guest_bytes: u64,
    pub open: u64,
    pub connected: u64,
    pub refused: u64,
    pub resets: u64,
    pub violations: u64,
}

unsafe extern "C" {
    pub fn un_vsock_new(
        enabled: c_int,
        buffer_size: u32,
        raise_cb: Option<unsafe extern "C" fn(*mut c_void)>,
        timer_cb: Option<unsafe extern "C" fn(*mut c_void)>,
        cb_ctx: *mut c_void,
    ) -> *mut UnVsock;
    pub fn un_vsock_retain(v: *mut UnVsock);
    pub fn un_vsock_release(v: *mut UnVsock);
    pub fn un_vsock_detach_callbacks(v: *mut UnVsock);
    pub fn un_vsock_shutdown(v: *mut UnVsock);
    pub fn un_vsock_is_enabled(v: *mut UnVsock) -> c_int;
    pub fn un_vsock_is_down(v: *mut UnVsock) -> c_int;
    pub fn un_vsock_stats(v: *mut UnVsock) -> UnVsockStats;
    pub fn un_vsock_next_timer_ns(v: *mut UnVsock) -> u64;
    pub fn un_vsock_tick(v: *mut UnVsock, now_ns: u64) -> c_int;
    pub fn un_vsock_wait_retry(v: *mut UnVsock, deadline_ns: u64) -> c_int;

    pub fn un_vsock_init(v: *mut UnVsock, guest_cid: u32, rx_max: u32) -> u32;
    pub fn un_vsock_send(
        v: *mut UnVsock,
        mem: *const u8,
        mem_size: usize,
        hdr_addr: u64,
        data_addr: u64,
        len: u32,
        out_raised: *mut c_int,
    ) -> u32;
    pub fn un_vsock_rx_len(v: *mut UnVsock) -> u32;
    pub fn un_vsock_recv(
        v: *mut UnVsock,
        mem: *mut u8,
        mem_size: usize,
        buf_addr: u64,
        max: u32,
        out_len: *mut u32,
    ) -> c_int;
    pub fn un_vsock_keep(v: *mut UnVsock, guest_port: u32, host_port: u32) -> u32;

    pub fn un_vsock_connect(
        v: *mut UnVsock,
        remote_port: u32,
        timeout_ms: c_int,
        out_conn: *mut *mut UnVsockConn,
    ) -> c_int;
    pub fn un_vsock_write_all_deadline(
        c: *mut UnVsockConn,
        data: *const u8,
        len: usize,
        deadline_ns: u64,
        out_queued: *mut usize,
    ) -> c_int;
    pub fn un_vsock_read_deadline(
        c: *mut UnVsockConn,
        buf: *mut u8,
        cap: usize,
        deadline_ns: u64,
        out_n: *mut usize,
    ) -> c_int;
    pub fn un_vsock_close(c: *mut UnVsockConn);
    pub fn un_vsock_reset(c: *mut UnVsockConn);
    pub fn un_vsock_conn_release(c: *mut UnVsockConn);
    pub fn un_vsock_conn_local_port(c: *const UnVsockConn) -> u32;
    pub fn un_vsock_conn_remote_port(c: *const UnVsockConn) -> u32;
}
