//! Task 3.3: WASI preview1 poll_oneoff, sched_yield, and proc_exit (design D3).

use std::{
    ffi::{c_int, c_void},
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant},
};
use unkernel_native::{RunEnd, ffi::*};

const WASI_ESUCCESS: u32 = 0;
const WASI_EBADF: u16 = 8;
const WASI_EFAULT: u32 = 21;
const WASI_EINVAL: u32 = 28;

const EVENTTYPE_CLOCK: u8 = 0;
const EVENTTYPE_FD_READ: u8 = 1;
const EVENTTYPE_FD_WRITE: u8 = 2;

const CLOCK_REALTIME: u32 = 0;
const CLOCK_MONOTONIC: u32 = 1;
const SUBCLOCK_ABSTIME: u16 = 1;

const SUB_SIZE: usize = 48;
const EV_SIZE: usize = 32;

struct Wait(*mut UnWaitState);

// UnWaitState is internally synchronized by a pthread mutex/condvar.
unsafe impl Send for Wait {}
unsafe impl Sync for Wait {}

#[derive(Clone, Copy)]
struct WaitHandle(*mut UnWaitState);
unsafe impl Send for WaitHandle {}

impl WaitHandle {
    fn ptr(self) -> *mut UnWaitState {
        self.0
    }
}

impl Wait {
    fn new() -> Self {
        let p = unsafe { un_wait_new() };
        assert!(!p.is_null());
        Self(p)
    }

    fn handle(&self) -> WaitHandle {
        WaitHandle(self.0)
    }

    fn stats(&self) -> UnWaitStats {
        unsafe { un_wait_stats(self.0) }
    }
}

impl Drop for Wait {
    fn drop(&mut self) {
        unsafe { un_wait_free(self.0) };
    }
}

fn write_clock_sub(mem: &mut [u8], off: usize, userdata: u64, clock_id: u32, timeout_ns: u64, flags: u16) {
    mem[off..off + SUB_SIZE].fill(0);
    mem[off..off + 8].copy_from_slice(&userdata.to_le_bytes());
    mem[off + 8] = EVENTTYPE_CLOCK;
    mem[off + 16..off + 20].copy_from_slice(&clock_id.to_le_bytes());
    mem[off + 24..off + 32].copy_from_slice(&timeout_ns.to_le_bytes());
    mem[off + 40..off + 42].copy_from_slice(&flags.to_le_bytes());
}

fn write_fd_sub(mem: &mut [u8], off: usize, userdata: u64, tag: u8, fd: u32) {
    mem[off..off + SUB_SIZE].fill(0);
    mem[off..off + 8].copy_from_slice(&userdata.to_le_bytes());
    mem[off + 8] = tag;
    mem[off + 16..off + 20].copy_from_slice(&fd.to_le_bytes());
}

#[derive(Debug, PartialEq, Eq)]
struct Event {
    userdata: u64,
    error: u16,
    ev_type: u8,
    nbytes: u64,
}

fn read_event(mem: &[u8], off: usize) -> Event {
    Event {
        userdata: u64::from_le_bytes(mem[off..off + 8].try_into().unwrap()),
        error: u16::from_le_bytes(mem[off + 8..off + 10].try_into().unwrap()),
        ev_type: mem[off + 10],
        nbytes: u64::from_le_bytes(mem[off + 16..off + 24].try_into().unwrap()),
    }
}

fn read_u32(mem: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(mem[off..off + 4].try_into().unwrap())
}

#[test]
fn ready_subscription_returns_at_once() {
    let w = Wait::new();
    let mut mem = vec![0u8; 4096];

    // 1. Expired monotonic clock (timeout = 0) returns immediately without idling.
    write_clock_sub(&mut mem, 0, 0x1111, CLOCK_MONOTONIC, 0, 0);
    let t0 = Instant::now();
    let rc = unsafe { un_poll_oneoff(w.0, mem.as_mut_ptr(), mem.len(), 0, 512, 1, 1024) };
    assert_eq!(rc, WASI_ESUCCESS);
    assert!(t0.elapsed() < Duration::from_millis(50));
    assert_eq!(read_u32(&mem, 1024), 1);
    assert_eq!(
        read_event(&mem, 512),
        Event { userdata: 0x1111, error: 0, ev_type: EVENTTYPE_CLOCK, nbytes: 0 }
    );
    assert_eq!(w.stats().idles, 0);

    // 2. FD_READ on stdin with queued bytes + FD_WRITE on stdout + bad fd.
    unsafe { un_wait_set_stdin_queued(w.0, 42) };
    write_fd_sub(&mut mem, 0, 10, EVENTTYPE_FD_READ, 0);
    write_fd_sub(&mut mem, SUB_SIZE, 20, EVENTTYPE_FD_WRITE, 1);
    write_fd_sub(&mut mem, 2 * SUB_SIZE, 30, EVENTTYPE_FD_READ, 99);
    let rc = unsafe { un_poll_oneoff(w.0, mem.as_mut_ptr(), mem.len(), 0, 512, 3, 1024) };
    assert_eq!(rc, WASI_ESUCCESS);
    assert_eq!(read_u32(&mem, 1024), 3);
    assert_eq!(
        read_event(&mem, 512),
        Event { userdata: 10, error: 0, ev_type: EVENTTYPE_FD_READ, nbytes: 42 }
    );
    assert_eq!(
        read_event(&mem, 512 + EV_SIZE),
        Event { userdata: 20, error: 0, ev_type: EVENTTYPE_FD_WRITE, nbytes: 0 }
    );
    assert_eq!(
        read_event(&mem, 512 + 2 * EV_SIZE),
        Event { userdata: 30, error: WASI_EBADF, ev_type: EVENTTYPE_FD_READ, nbytes: 0 }
    );
    assert_eq!(w.stats().idles, 0);

    // 3. Invalid arguments: nsubs == 0 -> EINVAL, out-of-bounds -> EFAULT.
    assert_eq!(
        unsafe { un_poll_oneoff(w.0, mem.as_mut_ptr(), mem.len(), 0, 512, 0, 1024) },
        WASI_EINVAL
    );
    assert_eq!(
        unsafe { un_poll_oneoff(w.0, mem.as_mut_ptr(), mem.len(), 4090, 512, 1, 1024) },
        WASI_EFAULT
    );
}

#[test]
fn clock_only_wait_returns_on_time_with_no_io() {
    let w = Wait::new();
    let mut mem = vec![0u8; 4096];

    // Two monotonic subscriptions: 400 ms and 80 ms. Must wake at ~80 ms for the earlier one.
    write_clock_sub(&mut mem, 0, 1, CLOCK_MONOTONIC, 400_000_000, 0);
    write_clock_sub(&mut mem, SUB_SIZE, 2, CLOCK_MONOTONIC, 80_000_000, 0);

    let t0 = Instant::now();
    let rc = unsafe { un_poll_oneoff(w.0, mem.as_mut_ptr(), mem.len(), 0, 512, 2, 1024) };
    let elapsed = t0.elapsed();
    assert_eq!(rc, WASI_ESUCCESS);
    assert!(elapsed >= Duration::from_millis(70), "returned too early: {elapsed:?}");
    assert!(elapsed < Duration::from_millis(500), "returned too late: {elapsed:?}");
    assert_eq!(read_u32(&mem, 1024), 1);
    assert_eq!(
        read_event(&mem, 512),
        Event { userdata: 2, error: 0, ev_type: EVENTTYPE_CLOCK, nbytes: 0 }
    );
    assert_eq!(w.stats().idles, 1);

    // Absolute realtime clock subscription (+60 ms).
    let target = unsafe { un_realtime_ns() } + 60_000_000;
    write_clock_sub(&mut mem, 0, 99, CLOCK_REALTIME, target, SUBCLOCK_ABSTIME);
    let t1 = Instant::now();
    let rc = unsafe { un_poll_oneoff(w.0, mem.as_mut_ptr(), mem.len(), 0, 512, 1, 1024) };
    let elapsed2 = t1.elapsed();
    assert_eq!(rc, WASI_ESUCCESS);
    assert!(elapsed2 >= Duration::from_millis(50), "realtime returned too early: {elapsed2:?}");
    assert!(elapsed2 < Duration::from_millis(500), "realtime returned too late: {elapsed2:?}");
    assert_eq!(read_u32(&mem, 1024), 1);
    assert_eq!(read_event(&mem, 512).userdata, 99);
}

unsafe extern "C" fn count_drain(ctx: *mut c_void) {
    let counter = unsafe { &*(ctx as *const AtomicU64) };
    counter.fetch_add(1, Ordering::SeqCst);
}

#[test]
fn io_completion_ends_wait_early() {
    let w = Wait::new();
    let drained = AtomicU64::new(0);
    unsafe {
        un_wait_set_drain_cb(w.0, Some(count_drain), (&drained as *const AtomicU64) as *mut c_void);
    }

    let mut mem = vec![0u8; 4096];
    write_clock_sub(&mut mem, 0, 7, CLOCK_MONOTONIC, 5_000_000_000, 0);

    let h = w.handle();
    let poster = thread::spawn(move || {
        thread::sleep(Duration::from_millis(40));
        unsafe { un_wait_post_io(h.ptr()) };
    });

    let t0 = Instant::now();
    let rc = unsafe { un_poll_oneoff(w.0, mem.as_mut_ptr(), mem.len(), 0, 512, 1, 1024) };
    let elapsed = t0.elapsed();
    poster.join().unwrap();

    assert_eq!(rc, WASI_ESUCCESS);
    assert!(elapsed < Duration::from_millis(500), "I/O completion did not wake early: {elapsed:?}");
    // Clock has not expired yet, so 0 clock events are ready, matching core.mjs.
    assert_eq!(read_u32(&mem, 1024), 0);
    assert_eq!(w.stats().io_drained, 1);
    assert_eq!(drained.load(Ordering::SeqCst), 1);
}

#[test]
fn host_wakeup_and_stdin_arrival_end_wait_early() {
    let w = Wait::new();
    let mut mem = vec![0u8; 4096];

    // 1. Host wakeup ends a 5 s clock wait early.
    write_clock_sub(&mut mem, 0, 8, CLOCK_MONOTONIC, 5_000_000_000, 0);
    let h = w.handle();
    let poster = thread::spawn(move || {
        thread::sleep(Duration::from_millis(40));
        unsafe { un_wait_post_wakeup(h.ptr()) };
    });
    let t0 = Instant::now();
    let rc = unsafe { un_poll_oneoff(w.0, mem.as_mut_ptr(), mem.len(), 0, 512, 1, 1024) };
    let elapsed = t0.elapsed();
    poster.join().unwrap();

    assert_eq!(rc, WASI_ESUCCESS);
    assert!(elapsed < Duration::from_millis(500), "host wakeup did not wake early: {elapsed:?}");
    assert_eq!(w.stats().wakeups_drained, 1);

    // 2. Stdin arrival ends an untimed FD_READ wait early and reports queued bytes.
    write_fd_sub(&mut mem, 0, 55, EVENTTYPE_FD_READ, 0);
    let h2 = w.handle();
    let writer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(40));
        unsafe { un_wait_set_stdin_queued(h2.ptr(), 12) };
    });
    let t1 = Instant::now();
    let rc = unsafe { un_poll_oneoff(w.0, mem.as_mut_ptr(), mem.len(), 0, 512, 1, 1024) };
    let elapsed2 = t1.elapsed();
    writer.join().unwrap();

    assert_eq!(rc, WASI_ESUCCESS);
    assert!(elapsed2 < Duration::from_millis(500), "stdin did not wake early: {elapsed2:?}");
    assert_eq!(read_u32(&mem, 1024), 1);
    assert_eq!(
        read_event(&mem, 512),
        Event { userdata: 55, error: 0, ev_type: EVENTTYPE_FD_READ, nbytes: 12 }
    );
}

#[test]
fn sched_yield_drains_without_switching() {
    let w = Wait::new();
    let drained = AtomicU64::new(0);
    unsafe {
        un_wait_set_drain_cb(w.0, Some(count_drain), (&drained as *const AtomicU64) as *mut c_void);
        un_wait_post_io(w.0);
        un_wait_post_io(w.0);
        un_wait_post_wakeup(w.0);
    }
    let tid_before = thread::current().id();
    let rc = unsafe { un_sched_yield(w.0) };
    let tid_after = thread::current().id();

    assert_eq!(rc, WASI_ESUCCESS);
    assert_eq!(tid_before, tid_after);
    let st = w.stats();
    assert_eq!(st.yields, 1);
    assert_eq!(st.io_drained, 2);
    assert_eq!(st.wakeups_drained, 1);
    assert_eq!(drained.load(Ordering::SeqCst), 1);
}

#[test]
fn proc_exit_records_code_and_never_returns() {
    for code in [0u32, 42, 253] {
        let w = Wait::new();
        let mut after_reached: c_int = 0;
        let reason = unsafe { un_test_guarded_proc_exit(w.0, code, &mut after_reached) };
        assert_eq!(RunEnd::from_code(reason), RunEnd::ProcExit);
        assert_eq!(after_reached, 0, "un_proc_exit must never return");
        assert_eq!(unsafe { un_last_exit_code() }, code);
        assert_eq!(unsafe { un_wait_has_exited(w.0) }, 1);
        assert_eq!(unsafe { un_wait_exit_code(w.0) }, code);
    }
}

#[test]
fn end_request_while_waiting_with_no_clock_transfers_to_root() {
    let w = Wait::new();
    let mut mem = vec![0u8; 4096];
    // Untimed FD_READ on stdin (no clock subscription).
    write_fd_sub(&mut mem, 0, 77, EVENTTYPE_FD_READ, 0);

    let h = w.handle();
    let stopper = thread::spawn(move || {
        thread::sleep(Duration::from_millis(40));
        unsafe { un_wait_request_end(h.ptr(), 77) };
    });

    let mut wasi_rc = 999u32;
    let mut after_reached: c_int = 0;
    let t0 = Instant::now();
    let reason = unsafe {
        un_test_guarded_poll_oneoff(w.0, mem.as_mut_ptr(), mem.len(), 0, 512, 1, 1024, &mut wasi_rc, &mut after_reached)
    };
    let elapsed = t0.elapsed();
    stopper.join().unwrap();

    assert_eq!(RunEnd::from_code(reason), RunEnd::Other(77));
    assert_eq!(after_reached, 0, "poll_oneoff must never return after end request");
    assert!(elapsed < Duration::from_millis(500), "end request did not wake wait early: {elapsed:?}");

    // Subsequent poll_oneoff and sched_yield also end immediately at entry.
    let mut after2: c_int = 0;
    let r2 = unsafe {
        un_test_guarded_poll_oneoff(w.0, mem.as_mut_ptr(), mem.len(), 0, 512, 1, 1024, &mut wasi_rc, &mut after2)
    };
    assert_eq!(RunEnd::from_code(r2), RunEnd::Other(77));
    assert_eq!(after2, 0);

    let mut after3: c_int = 0;
    let r3 = unsafe { un_test_guarded_sched_yield(w.0, &mut wasi_rc, &mut after3) };
    assert_eq!(RunEnd::from_code(r3), RunEnd::Other(77));
    assert_eq!(after3, 0);
}

#[test]
fn two_second_idle_wait_uses_negligible_kernel_thread_cpu() {
    let w = Wait::new();
    let mut mem = vec![0u8; 4096];
    write_clock_sub(&mut mem, 0, 2000, CLOCK_MONOTONIC, 2_000_000_000, 0);

    let cpu_before = unsafe { un_thread_cpu_ns() };
    let t0 = Instant::now();
    let rc = unsafe { un_poll_oneoff(w.0, mem.as_mut_ptr(), mem.len(), 0, 512, 1, 1024) };
    let wall = t0.elapsed();
    let cpu_after = unsafe { un_thread_cpu_ns() };
    let cpu_ns = cpu_after.saturating_sub(cpu_before);

    assert_eq!(rc, WASI_ESUCCESS);
    assert_eq!(read_u32(&mem, 1024), 1);
    assert_eq!(read_event(&mem, 512).userdata, 2000);
    assert!(wall >= Duration::from_millis(1950), "2 s wait ended early: {wall:?}");
    assert!(wall < Duration::from_millis(2600), "2 s wait overshot: {wall:?}");
    assert!(
        cpu_ns < 20_000_000,
        "kernel thread burned too much CPU during 2 s idle wait: {cpu_ns} ns"
    );
    eprintln!(
        "2 s idle wait: wall={:.3} s, kernel thread CPU={} us ({:.3} ms)",
        wall.as_secs_f64(),
        cpu_ns / 1_000,
        cpu_ns as f64 / 1_000_000.0
    );
}
