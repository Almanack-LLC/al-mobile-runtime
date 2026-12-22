//! The pinned kernel booted on the native host (PR A of the G2 wiring plan):
//! WASI, the idle wait, fibers, block devices and the import table, with
//! vendor/alpine.erofs as the distro disk.

use std::ffi::{c_char, CStr, CString};
use std::path::Path;
use std::ptr;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use unkernel_native::ffi::*;

struct K(*mut UnKernel);
unsafe impl Send for K {}
unsafe impl Sync for K {}

fn distro() -> CString {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/alpine.erofs");
    assert!(p.exists(), "{} is missing: run `mise run n1-fetch`", p.display());
    CString::new(p.to_str().unwrap()).unwrap()
}

fn config(distro: *const c_char, overlay: *const c_char, boot: *const UnBootOverrides) -> UnKernelConfig {
    UnKernelConfig {
        memory_mib: 512,
        distro_path: distro,
        overlay_path: overlay,
        boot,
        stack_size: 0,
        headroom: 0,
        cols: 0,
        rows: 0,
        no_vsock: 0,
    }
}

fn try_create(cfg: &UnKernelConfig) -> Result<K, String> {
    let mut err = [0 as c_char; 512];
    let k = unsafe { un_kernel_create(cfg, err.as_mut_ptr(), err.len()) };
    if k.is_null() {
        Err(unsafe { CStr::from_ptr(err.as_ptr()) }.to_string_lossy().into_owned())
    } else {
        Ok(K(k))
    }
}

fn create(distro: &CString) -> K {
    try_create(&config(distro.as_ptr(), ptr::null(), ptr::null())).unwrap_or_else(|e| panic!("create: {e}"))
}

fn none_with(cmdline: *const c_char) -> UnBootOverrides {
    UnBootOverrides { initrd_mode: UN_INITRD_NONE, initrd_data: ptr::null(), initrd_len: 0, cmdline, has_disks: 0 }
}

struct Run {
    k: &'static K,
    done: mpsc::Receiver<(i32, i32, u32, String)>,
    out: String,
}

impl Run {
    fn start(k: K) -> Run {
        let k: &'static K = Box::leak(Box::new(k));
        let (tx, done) = mpsc::channel();
        thread::spawn(move || {
            let mut r: UnKernelResult = unsafe { std::mem::zeroed() };
            unsafe { un_kernel_boot(k.0, &mut r) };
            let msg = unsafe { CStr::from_ptr(r.message.as_ptr()) }.to_string_lossy().into_owned();
            let _ = tx.send((r.reason, r.kind, r.exit_code, msg));
        });
        Run { k, done, out: String::new() }
    }

    fn pump(&mut self) {
        let mut buf = [0u8; 65536];
        loop {
            let n = unsafe { un_kernel_take_console(self.k.0, buf.as_mut_ptr(), buf.len()) };
            if n == 0 {
                break;
            }
            self.out.push_str(&String::from_utf8_lossy(&buf[..n]));
        }
    }

    /// Waits until the console output after `from` contains `needle`.
    fn wait_for(&mut self, from: usize, needle: &str, secs: u64) -> usize {
        let t = Instant::now();
        loop {
            self.pump();
            if let Some(i) = self.out[from.min(self.out.len())..].find(needle) {
                return from + i + needle.len();
            }
            if let Ok(end) = self.done.try_recv() {
                panic!("the guest ended ({end:?}) before {needle:?}; console:\n{}", self.out);
            }
            assert!(t.elapsed() < Duration::from_secs(secs), "no {needle:?} after {secs} s; console:\n{}", self.out);
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn send(&self, s: &str) {
        assert_eq!(unsafe { un_kernel_push_stdin(self.k.0, s.as_ptr(), s.len()) }, 0);
    }

    fn stop(self) -> (i32, i32, u32, String) {
        unsafe { un_kernel_request_end(self.k.0) };
        let end = self.done.recv_timeout(Duration::from_secs(30)).expect("the guest did not stop");
        unsafe { un_kernel_free(self.k.0) };
        end
    }
}

#[test]
fn the_pinned_kernel_boots_to_a_shell_and_reads_the_alpine_release() {
    let d = distro();
    for round in 0..2 {
        let mut run = Run::start(create(&d));
        let at = run.wait_for(0, "Linux version", 60);
        let at = run.wait_for(at, "Welcome to Alpine Linux v3.24", 120);
        // The shell's prompt ends with a cursor position request (DSR);
        // answer it as a terminal would, then run the command.
        let at = run.wait_for(at, "\x1b[6n", 30);
        run.send("\x1b[1;1R");
        run.send("cat /etc/alpine-release\n");
        let at = run.wait_for(at, "3.24.4", 30);
        // Task 4.4: the absent devices probed cleanly and made no nodes.
        run.send("ls /dev/fb* /dev/input 2>&1; echo fb-checked\n");
        let end = run.wait_for(at, "\nfb-checked", 30);
        let listing = run.out[at..end].to_string();
        assert!(!listing.contains("/dev/fb0\r") && listing.matches("No such file or directory").count() == 2,
                "round {round}: {listing:?}");
        let (reason, kind, _, msg) = run.stop();
        assert_eq!((reason, kind), (UN_HOST_STOP, UN_END_STOPPED), "round {round}: {msg}");
    }
}

#[test]
fn a_custom_initrd_and_cmdline_are_copied_when_the_kernel_is_made() {
    let d = distro();
    // The bundled initrd and cmdline, passed as the caller's own buffers,
    // which are wiped and freed before the boot.
    let k = {
        let mut n = 0usize;
        let p = unsafe { un_bundled_initrd(&mut n) };
        assert!(!p.is_null() && n > 0);
        let mut initrd = unsafe { std::slice::from_raw_parts(p, n) }.to_vec();
        let mut cn = 0usize;
        let cp = unsafe { un_bundled_cmdline(&mut cn) };
        assert!(!cp.is_null());
        let cmdline = unsafe { CStr::from_ptr(cp) }.to_owned();
        let mut ov = none_with(cmdline.as_ptr());
        ov.initrd_mode = UN_INITRD_CUSTOM;
        ov.initrd_data = initrd.as_ptr();
        ov.initrd_len = initrd.len();
        let k = try_create(&config(d.as_ptr(), ptr::null(), &ov)).unwrap_or_else(|e| panic!("create: {e}"));
        initrd.fill(0);
        drop(initrd);
        let mut cmdline = cmdline.into_bytes();
        cmdline.fill(b'x');
        drop(cmdline);
        k
    };
    let mut run = Run::start(k);
    let at = run.wait_for(0, "Welcome to Alpine Linux v3.24", 120);
    let at = run.wait_for(at, "\x1b[6n", 30);
    run.send("\x1b[1;1R");
    run.send("cat /etc/alpine-release\n");
    run.wait_for(at, "3.24.4", 30);
    let (reason, kind, _, msg) = run.stop();
    assert_eq!((reason, kind), (UN_HOST_STOP, UN_END_STOPPED), "{msg}");
}

#[test]
fn a_distro_needs_an_initrd_or_a_cmdline_as_in_the_js_host() {
    let d = distro();
    // No initrd, no cmdline: refused before any disk is opened (core.mjs:30283).
    let ov = none_with(ptr::null());
    let e = try_create(&config(d.as_ptr(), ptr::null(), &ov)).err().expect("a distro with no initrd and no cmdline");
    assert!(e.contains("distro: the kernel has no initramfs to mount it"), "{e}");

    // A custom initrd with no bytes is no initrd either: refused too.
    let mut ov = none_with(ptr::null());
    ov.initrd_mode = UN_INITRD_CUSTOM;
    ov.initrd_len = 4096;
    let e = try_create(&config(d.as_ptr(), ptr::null(), &ov)).err().expect("a distro with a NULL custom initrd and no cmdline");
    assert!(e.contains("distro: the kernel has no initramfs to mount it"), "{e}");

    // Custom bytes of length 0 are an initrd, as an empty Uint8Array is
    // truthy in JS: accepted (the default cmdline is then rdinit=/init).
    let empty = [0u8; 1];
    let mut ov = none_with(ptr::null());
    ov.initrd_mode = UN_INITRD_CUSTOM;
    ov.initrd_data = empty.as_ptr();
    ov.initrd_len = 0;
    let k = try_create(&config(d.as_ptr(), ptr::null(), &ov)).unwrap_or_else(|e| panic!("zero-length custom initrd: {e}"));
    unsafe { un_kernel_free(k.0) };

    // An explicit cmdline is the caller's choice: accepted.
    let cmdline = CString::new("console=hvc0 root=/dev/wda ro").unwrap();
    let ov = none_with(cmdline.as_ptr());
    let k = try_create(&config(d.as_ptr(), ptr::null(), &ov)).unwrap_or_else(|e| panic!("explicit cmdline: {e}"));
    unsafe { un_kernel_free(k.0) };

    // A generic disk with no distro keeps the generic disk cmdline: accepted.
    let path = std::env::temp_dir().join(format!("un-kernel-overlay-{}.img", std::process::id()));
    std::fs::write(&path, vec![0u8; 1 << 20]).unwrap();
    let overlay = CString::new(path.to_str().unwrap()).unwrap();
    let ov = none_with(ptr::null());
    let made = try_create(&config(ptr::null(), overlay.as_ptr(), &ov));
    let _ = std::fs::remove_file(&path);
    let k = made.unwrap_or_else(|e| panic!("a generic disk alone: {e}"));
    unsafe { un_kernel_free(k.0) };
}

struct Scenario {
    reason: i32,
    kind: i32,
    exit_code: u32,
    message: String,
    log: Vec<u64>,
    after: u32,
}

fn scenario(scen: i32) -> Scenario {
    let d = distro();
    let cfg = UnKernelConfig {
        memory_mib: 512,
        distro_path: d.as_ptr(),
        overlay_path: ptr::null(),
        boot: ptr::null(),
        stack_size: 0,
        headroom: 0,
        cols: 0,
        rows: 0,
        no_vsock: 0,
    };
    let mut log = [0u64; 32];
    let mut n = 0usize;
    let mut r: UnKernelResult = unsafe { std::mem::zeroed() };
    let mut after = 0u32;
    let reason = unsafe { un_kernel_test_run(scen, &cfg, log.as_mut_ptr(), log.len(), &mut n, &mut r, &mut after) };
    let message = unsafe { CStr::from_ptr(r.message.as_ptr()) }.to_string_lossy().into_owned();
    assert!(reason >= 0, "scenario {scen}: {message}");
    Scenario { reason, kind: r.kind, exit_code: r.exit_code, message, log: log[..n].to_vec(), after }
}

const UN_PROC_EXIT: i32 = 103;
const UN_GUEST_FATAL: i32 = 102;

#[test]
fn an_irq_raised_before_a_switch_reaches_the_fresh_task_and_the_resumed_one() {
    let s = scenario(1);
    assert_eq!((s.reason, s.kind, s.exit_code), (UN_PROC_EXIT, UN_END_HALT, 0), "{}", s.message);
    // Not folded until a re-entry; the fresh task sees 0x10 at its start,
    // the resumed task sees 0x20 when its switch returns.
    assert_eq!(s.log, [0, 1, 2, 0x10, 0x20]);
    assert_eq!(s.after, 0, "a raise after the guest ended is dropped");
}

#[test]
fn an_irq_raised_during_an_idle_wait_is_in_the_word_when_poll_oneoff_returns() {
    let s = scenario(2);
    assert_eq!((s.reason, s.kind), (UN_PROC_EXIT, UN_END_HALT), "{}", s.message);
    assert_eq!(s.log, [0, 0x40, 1], "rc, word, woken early");
}

#[test]
fn a_stop_request_ends_the_guest_at_wasm_switch_to() {
    let s = scenario(3);
    assert_eq!((s.reason, s.kind), (UN_HOST_STOP, UN_END_STOPPED), "{}", s.message);
    assert!(s.log.is_empty());
}

#[test]
fn proc_exit_253_is_a_panic_with_the_stderr_text() {
    let s = scenario(4);
    assert_eq!((s.reason, s.kind, s.exit_code), (UN_PROC_EXIT, UN_END_PANIC, 253));
    assert_eq!(s.message, "Kernel panic - not syncing: boom");
    assert_eq!(s.log, [0], "fd_write succeeded");
}

#[test]
fn start_returning_is_fatal() {
    let s = scenario(5);
    assert_eq!((s.reason, s.kind), (UN_GUEST_FATAL, UN_END_FATAL));
    assert_eq!(s.message, "_start returned");
}

#[test]
fn snapshot_point_and_dump_stacktrace_follow_the_js_host() {
    let s = scenario(6);
    assert_eq!((s.reason, s.kind, s.exit_code), (UN_PROC_EXIT, UN_END_HALT, 9), "{}", s.message);
    assert_eq!(s.log, [(-16i32) as u32 as u64, 0]);
}

#[test]
fn the_memory_size_is_checked_against_the_kernels_limits() {
    for (mib, ok) in [(8u32, false), (11, true), (4096, true), (4097, false)] {
        let cfg = UnKernelConfig {
            memory_mib: mib,
            distro_path: ptr::null(),
            overlay_path: ptr::null(),
            boot: ptr::null(),
            stack_size: 0,
            headroom: 0,
            cols: 0,
            rows: 0,
            no_vsock: 0,
        };
        let mut err = [0 as std::ffi::c_char; 256];
        let k = unsafe { un_kernel_create(&cfg, err.as_mut_ptr(), err.len()) };
        let msg = unsafe { CStr::from_ptr(err.as_ptr()) }.to_string_lossy().into_owned();
        if ok {
            // 11 MiB (176 pages) passes the page check but not the initrd's.
            if mib == 11 {
                assert!(k.is_null() && msg.contains("not enough memory for the"), "{mib} MiB: {msg}");
            } else {
                assert!(!k.is_null(), "{mib} MiB: {msg}");
                unsafe { un_kernel_free(k) };
            }
        } else {
            assert!(k.is_null() && msg.contains("pages; the kernel takes 175 to 65536"), "{mib} MiB: {msg}");
        }
    }
}
