//! Task 4.5: C-ABI app API tests (`c/un_app.{h,c}`, design D9).

use std::ffi::{CStr, CString, c_char, c_void};
use std::path::Path;
use std::ptr;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use unkernel_native::ffi::*;

fn distro_cstr() -> CString {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/alpine.erofs");
    assert!(p.exists(), "{} is missing: run `mise run n1-fetch`", p.display());
    CString::new(p.to_str().unwrap()).unwrap()
}

fn default_cfg(distro: &CString) -> UnAppConfig {
    UnAppConfig {
        kernel: UnKernelConfig {
            memory_mib: 512,
            distro_path: distro.as_ptr(),
            overlay_path: ptr::null(),
            boot: ptr::null(),
            stack_size: 0,
            headroom: 0,
            cols: 80,
            rows: 24,
        },
        jit: 0,
        on_end: None,
        on_end_ctx: ptr::null_mut(),
    }
}

struct App(*mut UnApp);
unsafe impl Send for App {}

impl App {
    fn boot(cfg: &UnAppConfig) -> Self {
        let mut err = [0 as c_char; 512];
        let a = unsafe { un_app_boot(cfg, err.as_mut_ptr(), err.len()) };
        assert!(!a.is_null(), "un_app_boot failed: {}", unsafe { CStr::from_ptr(err.as_ptr()) }.to_string_lossy());
        Self(a)
    }

    fn write(&self, s: &str) {
        assert_eq!(unsafe { un_app_write(self.0, s.as_ptr(), s.len()) }, UN_APP_OK);
    }

    fn read_until(&self, acc: &mut String, from: usize, needle: &str, secs: u64) -> usize {
        let deadline = Instant::now() + Duration::from_secs(secs);
        let mut buf = [0u8; 65536];
        let mut ev: UnAppEvent = unsafe { std::mem::zeroed() };
        loop {
            if let Some(i) = acc[from.min(acc.len())..].find(needle) {
                return from + i + needle.len();
            }
            let now = Instant::now();
            assert!(now < deadline, "timeout waiting for {needle:?}; console:\n{acc}");
            let rem_ms = (deadline - now).as_millis().min(5000) as i32;
            let rc = unsafe { un_app_read(self.0, buf.as_mut_ptr(), buf.len(), rem_ms, &mut ev) };
            assert_eq!(rc, UN_APP_OK);
            match ev.type_ {
                UN_APP_EV_CONSOLE => acc.push_str(&String::from_utf8_lossy(&buf[..ev.len])),
                UN_APP_EV_EXIT => panic!("guest exited (status {}) before {needle:?}; console:\n{acc}", ev.status),
                UN_APP_EV_NONE => {}
                other => panic!("unexpected event type {other}"),
            }
        }
    }

    fn drain_quiet(&self, acc: &mut String, quiet_ms: i32) {
        let mut buf = [0u8; 65536];
        let mut ev: UnAppEvent = unsafe { std::mem::zeroed() };
        loop {
            let rc = unsafe { un_app_read(self.0, buf.as_mut_ptr(), buf.len(), quiet_ms, &mut ev) };
            assert_eq!(rc, UN_APP_OK);
            match ev.type_ {
                UN_APP_EV_CONSOLE => acc.push_str(&String::from_utf8_lossy(&buf[..ev.len])),
                UN_APP_EV_NONE => break,
                UN_APP_EV_EXIT => panic!("guest exited unexpectedly while draining"),
                other => panic!("unexpected event type {other}"),
            }
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        unsafe { un_app_free(self.0) };
    }
}

#[test]
fn boot_to_shell_via_events_and_run_uname() {
    let d = distro_cstr();
    let app = App::boot(&default_cfg(&d));
    let mut out = String::new();
    let at = app.read_until(&mut out, 0, "Welcome to Alpine Linux v3.24", 60);
    let at = app.read_until(&mut out, at, "\x1b[6n", 30);
    app.write("\x1b[1;1R");
    app.write("uname -a\n");
    app.read_until(&mut out, at, "aarch64", 30);
}

#[test]
fn idle_echo_wakes_wait_by_host_input_before_deadline() {
    let d = distro_cstr();
    let app = App::boot(&default_cfg(&d));
    let mut out = String::new();
    let at = app.read_until(&mut out, 0, "Welcome to Alpine Linux v3.24", 60);
    let _at = app.read_until(&mut out, at, "\x1b[6n", 30);
    app.write("\x1b[1;1R");
    // Drain until 500 ms with no console output.
    app.drain_quiet(&mut out, 500);

    // Watch a blocking idle wait whose clock deadline is >= 200 ms away (capped at 10 s).
    let mut cur = UnWaitRecord::default();
    let watch_deadline = Instant::now() + Duration::from_secs(10);
    let armed_id = loop {
        unsafe { un_app_wait_current(app.0, &mut cur) };
        let now = unsafe { un_monotonic_ns() };
        if cur.id != 0 && cur.deadline_ns > now && (cur.deadline_ns - now) >= 100_000_000 {
            if unsafe { un_app_wait_watch(app.0, cur.id) } == 0 {
                break cur.id;
            }
        }
        assert!(
            Instant::now() < watch_deadline,
            "timed out acquiring a long idle wait; last record={cur:?}"
        );
        thread::sleep(Duration::from_millis(5));
    };

    let from = out.len();
    let t0 = unsafe { un_monotonic_ns() };
    app.write("echo idle-ping\n");
    app.read_until(&mut out, from, "idle-ping", 10);
    let t1 = unsafe { un_monotonic_ns() };

    let mut rec = UnWaitRecord::default();
    let deadline_poll = Instant::now() + Duration::from_secs(2);
    while unsafe { un_app_wait_watched(app.0, armed_id, &mut rec) } == 0 {
        assert!(Instant::now() < deadline_poll, "watched wait {armed_id} did not complete");
        thread::sleep(Duration::from_millis(1));
    }

    assert_eq!(rec.id, armed_id);
    assert_eq!(rec.cause, UN_WAKE_HOST_INPUT, "expected host input wakeup, got cause={}", rec.cause);
    assert!(rec.ended_ns >= t0, "ended_ns {} < t0 {}", rec.ended_ns, t0);
    assert!(rec.ended_ns < rec.deadline_ns, "ended_ns {} >= deadline_ns {}", rec.ended_ns, rec.deadline_ns);
    let wake_ms = (rec.ended_ns - t0) as f64 / 1e6;
    let echo_ms = (t1 - t0) as f64 / 1e6;
    let rem_ms = (rec.deadline_ns - rec.ended_ns) as f64 / 1e6;
    eprintln!(
        "[idle-echo] wait_id={} wake={:.2}ms echo={:.2}ms before_deadline={:.1}ms",
        rec.id, wake_ms, echo_ms, rem_ms
    );
    assert!(t1 - t0 < 1_000_000_000, "echo latency {echo_ms:.2}ms exceeded 1 s regression bound");
}

#[test]
fn resize_wakes_idle_wait_as_host_not_input() {
    let d = distro_cstr();
    let app = App::boot(&default_cfg(&d));
    let mut out = String::new();
    let at = app.read_until(&mut out, 0, "Welcome to Alpine Linux v3.24", 60);
    let _at = app.read_until(&mut out, at, "\x1b[6n", 30);
    app.write("\x1b[1;1R");
    app.drain_quiet(&mut out, 500);

    let mut cur = UnWaitRecord::default();
    let watch_deadline = Instant::now() + Duration::from_secs(10);
    let armed_id = loop {
        unsafe { un_app_wait_current(app.0, &mut cur) };
        let now = unsafe { un_monotonic_ns() };
        if cur.id != 0 && cur.deadline_ns > now && (cur.deadline_ns - now) >= 100_000_000 {
            if unsafe { un_app_wait_watch(app.0, cur.id) } == 0 {
                break cur.id;
            }
        }
        assert!(
            Instant::now() < watch_deadline,
            "timed out acquiring a long idle wait for resize; last record={cur:?}"
        );
        thread::sleep(Duration::from_millis(5));
    };

    // Resize to a new size with NO stdin input: must wake with UN_WAKE_HOST, not UN_WAKE_HOST_INPUT.
    assert_eq!(unsafe { un_app_resize(app.0, 100, 30) }, UN_APP_OK);

    let mut rec = UnWaitRecord::default();
    let poll_deadline = Instant::now() + Duration::from_secs(2);
    while unsafe { un_app_wait_watched(app.0, armed_id, &mut rec) } == 0 {
        assert!(Instant::now() < poll_deadline, "watched wait {armed_id} did not end on resize");
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(rec.id, armed_id);
    assert_ne!(rec.cause, UN_WAKE_HOST_INPUT, "resize must not be attributed to host input");
    assert_eq!(rec.cause, UN_WAKE_HOST, "expected UN_WAKE_HOST on resize, got {}", rec.cause);
    assert!(rec.ended_ns < rec.deadline_ns, "resize wake did not happen before deadline");
}

#[test]
fn stop_ended_and_free_while_running() {
    let d = distro_cstr();
    let app = App::boot(&default_cfg(&d));
    let mut out = String::new();
    app.read_until(&mut out, 0, "Welcome to Alpine Linux v3.24", 60);
    assert_eq!(unsafe { un_app_ended(app.0, ptr::null_mut()) }, 0);

    unsafe { un_app_stop(app.0) };
    let mut buf = [0u8; 4096];
    let mut ev: UnAppEvent = unsafe { std::mem::zeroed() };
    loop {
        assert_eq!(unsafe { un_app_read(app.0, buf.as_mut_ptr(), buf.len(), 5000, &mut ev) }, UN_APP_OK);
        if ev.type_ == UN_APP_EV_EXIT {
            assert_eq!(ev.exit.kind, UN_END_STOPPED);
            assert_eq!(ev.status, 0);
            break;
        }
    }
    let mut res: UnKernelResult = unsafe { std::mem::zeroed() };
    assert_eq!(unsafe { un_app_ended(app.0, &mut res) }, 1);
    assert_eq!(res.kind, UN_END_STOPPED);

    // Calling un_app_free on a running guest stops and joins it cleanly.
    let running = App::boot(&default_cfg(&d));
    let mut out2 = String::new();
    running.read_until(&mut out2, 0, "Linux version", 60);
    drop(running);
}

#[test]
fn read_edge_cases_peek_and_set_jit() {
    let d = distro_cstr();
    let app = App::boot(&default_cfg(&d));
    assert_eq!(unsafe { un_app_set_jit(app.0, 0) }, UN_APP_OK);
    assert_eq!(unsafe { un_app_set_jit(app.0, 1) }, UN_APP_EUNSUPPORTED);

    // NULL buf with cap > 0 -> EINVAL.
    let mut ev: UnAppEvent = unsafe { std::mem::zeroed() };
    assert_eq!(unsafe { un_app_read(app.0, ptr::null_mut(), 16, 0, &mut ev) }, UN_APP_EINVAL);
    assert_eq!(unsafe { un_app_read(app.0, ptr::null_mut(), 0, 0, ptr::null_mut()) }, UN_APP_EINVAL);

    // Wait for boot, stop the guest, then push trailing bytes so BOTH output
    // and ended are pending at once.
    let mut out = String::new();
    app.read_until(&mut out, 0, "Welcome to Alpine Linux v3.24", 60);
    unsafe { un_app_stop(app.0) };
    let deadline = Instant::now() + Duration::from_secs(10);
    while unsafe { un_app_ended(app.0, ptr::null_mut()) } == 0 {
        assert!(Instant::now() < deadline, "guest did not end after stop");
        thread::sleep(Duration::from_millis(5));
    }
    // Drain any residual boot output, then inject known trailing bytes.
    let mut drain = [0u8; 4096];
    loop {
        assert_eq!(unsafe { un_app_read(app.0, drain.as_mut_ptr(), drain.len(), 0, &mut ev) }, UN_APP_OK);
        if ev.type_ == UN_APP_EV_EXIT {
            break;
        }
    }
    assert_eq!(unsafe { un_app_test_push_console(app.0, b"TAIL".as_ptr(), 4) }, UN_APP_OK);

    // With both output and end pending, cap == 0 peeks CONSOLE (len 4) without consuming.
    assert_eq!(unsafe { un_app_read(app.0, ptr::null_mut(), 0, 0, &mut ev) }, UN_APP_OK);
    assert_eq!(ev.type_, UN_APP_EV_CONSOLE);
    assert_eq!(ev.len, 4);
    assert_eq!(unsafe { un_app_ended(app.0, ptr::null_mut()) }, 1);

    // Draining with cap > 0 returns the final bytes, then EXIT, then EXIT again.
    let mut buf = [0u8; 16];
    assert_eq!(unsafe { un_app_read(app.0, buf.as_mut_ptr(), buf.len(), 0, &mut ev) }, UN_APP_OK);
    assert_eq!(ev.type_, UN_APP_EV_CONSOLE);
    assert_eq!(&buf[..ev.len], b"TAIL");

    assert_eq!(unsafe { un_app_read(app.0, buf.as_mut_ptr(), buf.len(), 0, &mut ev) }, UN_APP_OK);
    assert_eq!(ev.type_, UN_APP_EV_EXIT);
    assert_eq!(ev.status, 0);

    assert_eq!(unsafe { un_app_read(app.0, buf.as_mut_ptr(), buf.len(), 0, &mut ev) }, UN_APP_OK);
    assert_eq!(ev.type_, UN_APP_EV_EXIT);
}

#[test]
fn wait_boundary_race_never_loses_console_or_exit_wakeup() {
    let d = distro_cstr();
    let app = App::boot(&default_cfg(&d));
    let mut out = String::new();
    let at = app.read_until(&mut out, 0, "Welcome to Alpine Linux v3.24", 60);
    let _at = app.read_until(&mut out, at, "\x1b[6n", 30);
    app.write("\x1b[1;1R");
    app.drain_quiet(&mut out, 300);

    // Gate released by the one-shot hook inside un_app_read while a->mu is held.
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let gate_ptr = Arc::into_raw(Arc::clone(&gate)) as *mut c_void;

    unsafe extern "C" fn release_producer(ctx: *mut c_void) {
        let g = unsafe { Arc::from_raw(ctx as *const (Mutex<bool>, Condvar)) };
        *g.0.lock().unwrap() = true;
        g.1.notify_one();
    }

    unsafe { un_app_test_set_wait_hook(app.0, Some(release_producer), gate_ptr) };

    let app_addr = app.0 as usize;
    let gate_prod = Arc::clone(&gate);
    let prod = thread::spawn(move || {
        let mut g = gate_prod.0.lock().unwrap();
        while !*g {
            g = gate_prod.1.wait(g).unwrap();
        }
        let a = app_addr as *mut UnApp;
        let _ = unsafe { un_app_test_push_console(a, b"RACE-OK".as_ptr(), 7) };
        unsafe { un_app_stop(a) };
    });

    let t0 = Instant::now();
    let mut buf = [0u8; 4096];
    let mut ev: UnAppEvent = unsafe { std::mem::zeroed() };
    let mut saw_payload = String::new();
    let mut saw_exit = false;
    while !saw_exit {
        assert_eq!(unsafe { un_app_read(app.0, buf.as_mut_ptr(), buf.len(), 5000, &mut ev) }, UN_APP_OK);
        match ev.type_ {
            UN_APP_EV_CONSOLE => saw_payload.push_str(&String::from_utf8_lossy(&buf[..ev.len])),
            UN_APP_EV_EXIT => {
                assert_eq!(ev.status, 0);
                saw_exit = true;
            }
            UN_APP_EV_NONE => panic!("un_app_read timed out — lost wakeup at wait boundary!"),
            other => panic!("unexpected event {other}"),
        }
    }
    prod.join().unwrap();
    assert!(saw_payload.contains("RACE-OK"), "missing payload, got {saw_payload:?}");
    assert!(t0.elapsed() < Duration::from_secs(3), "took too long: {:?}", t0.elapsed());
}

#[test]
fn boot_failures_return_null_with_message() {
    let d = distro_cstr();
    let mut err = [0 as c_char; 512];

    // Memory too small.
    let mut cfg = default_cfg(&d);
    cfg.kernel.memory_mib = 8;
    assert!(unsafe { un_app_boot(&cfg, err.as_mut_ptr(), err.len()) }.is_null());
    let msg = unsafe { CStr::from_ptr(err.as_ptr()) }.to_string_lossy().into_owned();
    assert!(msg.contains("pages; the kernel takes 175 to 65536"), "unexpected msg: {msg}");

    // JIT requested.
    let mut cfg = default_cfg(&d);
    cfg.jit = 1;
    assert!(unsafe { un_app_boot(&cfg, err.as_mut_ptr(), err.len()) }.is_null());
    let msg = unsafe { CStr::from_ptr(err.as_ptr()) }.to_string_lossy().into_owned();
    assert!(msg.contains("JIT"), "unexpected msg: {msg}");

    // Distro with no initrd and NULL cmdline is refused (keeps #34's refusal).
    let ov = UnBootOverrides {
        initrd_mode: UN_INITRD_NONE,
        initrd_data: ptr::null(),
        initrd_len: 0,
        cmdline: ptr::null(),
        has_disks: 1,
    };
    let mut cfg = default_cfg(&d);
    cfg.kernel.boot = &ov;
    assert!(unsafe { un_app_boot(&cfg, err.as_mut_ptr(), err.len()) }.is_null());
    let msg = unsafe { CStr::from_ptr(err.as_ptr()) }.to_string_lossy().into_owned();
    assert!(msg.contains("no initramfs"), "unexpected msg: {msg}");
}
