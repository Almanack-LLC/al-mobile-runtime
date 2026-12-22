//! kwtty guest agent, C-ABI spawn/poweroff, and lifecycle tests (task 4.3 PR 2).

use std::ffi::{CStr, CString, c_char, c_int};
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use unkernel_native::ffi::*;

fn alpine_distro() -> CString {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/alpine.erofs");
    assert!(p.exists(), "missing vendor/alpine.erofs; run `mise run n1-fetch`");
    CString::new(p.to_str().unwrap()).unwrap()
}

fn app_cfg(distro: Option<&CString>, no_vsock: bool) -> UnAppConfig {
    UnAppConfig {
        kernel: UnKernelConfig {
            memory_mib: 512,
            distro_path: distro.map_or(ptr::null(), |c| c.as_ptr()),
            overlay_path: ptr::null(),
            boot: ptr::null(),
            stack_size: 0,
            headroom: 0,
            cols: 80,
            rows: 24,
            no_vsock: if no_vsock { 1 } else { 0 },
        },
        jit: 0,
        on_end: None,
        on_end_ctx: ptr::null_mut(),
        on_diag: None,
        on_diag_ctx: ptr::null_mut(),
    }
}

struct AppGuard(*mut UnApp);
unsafe impl Send for AppGuard {}
impl AppGuard {
    fn boot(cfg: &UnAppConfig) -> Self {
        let mut err = [0 as c_char; 512];
        let a = unsafe { un_app_boot(cfg, err.as_mut_ptr(), err.len()) };
        assert!(
            !a.is_null(),
            "un_app_boot failed: {}",
            unsafe { CStr::from_ptr(err.as_ptr()) }.to_string_lossy()
        );
        Self(a)
    }
}
impl Drop for AppGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { un_app_free(self.0) };
        }
    }
}

struct ProcGuard(*mut UnAppProc);
unsafe impl Send for ProcGuard {}
impl Drop for ProcGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { un_app_proc_free(self.0) };
        }
    }
}

fn spawn_simple(
    app: *mut UnApp,
    file: &str,
    args: &[&str],
    mode: c_int,
    cols: u16,
    rows: u16,
    timeout_ms: c_int,
) -> Result<ProcGuard, (c_int, String)> {
    let file_c = CString::new(file).unwrap();
    let args_c: Vec<CString> = args.iter().map(|s| CString::new(*s).unwrap()).collect();
    let args_ptrs: Vec<*const c_char> = args_c.iter().map(|c| c.as_ptr()).collect();
    let cfg = UnAppSpawnConfig {
        file: file_c.as_ptr(),
        args: if args_ptrs.is_empty() { ptr::null() } else { args_ptrs.as_ptr() },
        argc: args_ptrs.len(),
        env: ptr::null(),
        envc: 0,
        cwd: ptr::null(),
        user: ptr::null(),
        term: ptr::null(),
        mode,
        cols,
        rows,
        timeout_ms,
    };
    let mut rc: c_int = 0;
    let mut err = [0 as c_char; 512];
    let p = unsafe { un_app_spawn(app, &cfg, &mut rc, err.as_mut_ptr(), err.len()) };
    if p.is_null() {
        let msg = unsafe { CStr::from_ptr(err.as_ptr()) }.to_string_lossy().into_owned();
        Err((rc, msg))
    } else {
        Ok(ProcGuard(p))
    }
}

fn read_until(p: *mut UnAppProc, needle: &str, deadline: Instant, answer_dsr: bool) -> String {
    let mut acc = Vec::new();
    let mut buf = [0u8; 4096];
    let mut ev: UnAppProcEvent = unsafe { std::mem::zeroed() };
    let mut dsr_sent = false;
    while Instant::now() < deadline {
        let rem = deadline.saturating_duration_since(Instant::now());
        let tmo = rem.as_millis().clamp(1, 200) as c_int;
        let rc = unsafe { un_app_proc_read(p, buf.as_mut_ptr(), buf.len(), tmo, &mut ev) };
        assert_eq!(rc, UN_APP_OK);
        if ev.type_ == UN_PROC_EV_STDOUT || ev.type_ == UN_PROC_EV_STDERR {
            acc.extend_from_slice(&buf[..ev.len]);
            if answer_dsr && !dsr_sent && acc.windows(4).any(|w| w == b"\x1b[6n") {
                dsr_sent = true;
                let reply = b"\x1b[1;1R";
                let _ = unsafe { un_app_proc_write(p, reply.as_ptr(), reply.len(), 2000, ptr::null_mut()) };
            }
            let text = String::from_utf8_lossy(&acc);
            if text.contains(needle) {
                return text.into_owned();
            }
        } else if ev.type_ == UN_PROC_EV_EXIT {
            break;
        }
    }
    let text = String::from_utf8_lossy(&acc).into_owned();
    panic!("timed out waiting for {needle:?}; output so far:\n{text}");
}

#[test]
fn pty_spawn_and_resize_stty_size() {
    let distro = alpine_distro();
    let app = AppGuard::boot(&app_cfg(Some(&distro), false));
    let deadline = Instant::now() + Duration::from_secs(30);

    let p = spawn_simple(app.0, "/bin/sh", &["-l"], UN_SPAWN_PTY, 80, 24, 30_000)
        .expect("spawn /bin/sh -l in 80x24 PTY");
    assert!(unsafe { un_app_proc_pid(p.0) } > 0);

    // Wait for shell readiness (answering any DSR cursor query).
    let cmd_ready = b"echo READY_PTY_1\n";
    assert_eq!(
        unsafe { un_app_proc_write(p.0, cmd_ready.as_ptr(), cmd_ready.len(), 5000, ptr::null_mut()) },
        UN_APP_OK
    );
    let _ = read_until(p.0, "READY_PTY_1", deadline, true);

    // Check initial 80x24 -> `stty size` prints `24 80`.
    let cmd_stty = b"stty size\n";
    assert_eq!(
        unsafe { un_app_proc_write(p.0, cmd_stty.as_ptr(), cmd_stty.len(), 5000, ptr::null_mut()) },
        UN_APP_OK
    );
    let out1 = read_until(p.0, "24 80", deadline, true);
    assert!(out1.contains("24 80"), "expected 24 80, got:\n{out1}");

    // Resize to 100x30 -> `stty size` prints `30 100`.
    assert_eq!(unsafe { un_app_proc_resize(p.0, 100, 30) }, UN_APP_OK);
    assert_eq!(
        unsafe { un_app_proc_write(p.0, cmd_stty.as_ptr(), cmd_stty.len(), 5000, ptr::null_mut()) },
        UN_APP_OK
    );
    let out2 = read_until(p.0, "30 100", deadline, true);
    assert!(out2.contains("30 100"), "expected 30 100, got:\n{out2}");

    // Exit cleanly and verify repeated EXIT reads.
    let cmd_exit = b"exit 0\n";
    assert_eq!(
        unsafe { un_app_proc_write(p.0, cmd_exit.as_ptr(), cmd_exit.len(), 5000, ptr::null_mut()) },
        UN_APP_OK
    );
    let mut buf = [0u8; 4096];
    let mut ev: UnAppProcEvent = unsafe { std::mem::zeroed() };
    loop {
        assert!(Instant::now() < deadline, "timed out waiting for shell EXIT");
        assert_eq!(unsafe { un_app_proc_read(p.0, buf.as_mut_ptr(), buf.len(), 200, &mut ev) }, UN_APP_OK);
        if ev.type_ == UN_PROC_EV_EXIT {
            break;
        }
    }
    assert_eq!(ev.end_kind, UN_PROC_END_EXIT);
    assert_eq!(ev.exit_code, 0);
    assert_eq!(ev.status, 0);

    // Repeated read returns the same EXIT immediately without blocking.
    let mut ev2: UnAppProcEvent = unsafe { std::mem::zeroed() };
    assert_eq!(unsafe { un_app_proc_read(p.0, buf.as_mut_ptr(), buf.len(), 0, &mut ev2) }, UN_APP_OK);
    assert_eq!(ev2.type_, UN_PROC_EV_EXIT);
    assert_eq!(ev2.exit_code, 0);
}

#[test]
fn poweroff_clean_halt_and_edge_cases() {
    let distro = alpine_distro();

    // 1. Clean poweroff on Alpine -> UN_APP_OK, UN_END_HALT, exit_code == 0.
    {
        let app = AppGuard::boot(&app_cfg(Some(&distro), false));
        let rc = unsafe { un_app_poweroff(app.0, 30_000) };
        assert_eq!(rc, UN_APP_OK, "un_app_poweroff must return UN_APP_OK");
        let mut res: UnKernelResult = unsafe { std::mem::zeroed() };
        assert_eq!(unsafe { un_app_ended(app.0, &mut res) }, 1);
        assert_eq!(res.kind, UN_END_HALT);
        assert_eq!(res.exit_code, 0);
        // Already-halted app with code 0 returns UN_APP_OK immediately.
        assert_eq!(unsafe { un_app_poweroff(app.0, 1000) }, UN_APP_OK);
    }

    // 2. Already-stopped app (UN_END_STOPPED, not UN_END_HALT) -> UN_APP_EIO.
    {
        let app = AppGuard::boot(&app_cfg(Some(&distro), false));
        unsafe { un_app_stop(app.0) };
        let dl = Instant::now() + Duration::from_secs(5);
        while unsafe { un_app_ended(app.0, ptr::null_mut()) } == 0 {
            assert!(Instant::now() < dl);
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(unsafe { un_app_poweroff(app.0, 1000) }, UN_APP_EIO);
    }

    // 3. Guest without kwbox (rdinit=/bin/sh, no port 1022 listener) -> UN_APP_ETIMEDOUT within budget, guest still running.
    {
        let cmdline = CString::new("console=hvc0 rdinit=/bin/sh").unwrap();
        let ov = UnBootOverrides {
            initrd_mode: UN_INITRD_BUNDLED,
            initrd_data: ptr::null(),
            initrd_len: 0,
            cmdline: cmdline.as_ptr(),
            has_disks: 0,
        };
        let mut cfg = app_cfg(None, false);
        cfg.kernel.boot = &ov;
        let app = AppGuard::boot(&cfg);
        let t0 = Instant::now();
        let rc = unsafe { un_app_poweroff(app.0, 600) };
        assert_eq!(rc, UN_APP_ETIMEDOUT);
        assert!(t0.elapsed() < Duration::from_secs(3));
        assert_eq!(unsafe { un_app_ended(app.0, ptr::null_mut()) }, 0, "guest must still be running");
    }
}

#[test]
fn cancel_with_busy_writer_slot_terminates_real_alpine_child() {
    let distro = alpine_distro();
    let app = AppGuard::boot(&app_cfg(Some(&distro), false));

    // Spawn a child that never reads stdin.
    let p = spawn_simple(app.0, "/bin/sleep", &["100"], UN_SPAWN_PIPES, 0, 0, 30_000)
        .expect("spawn /bin/sleep 100");
    let child_pid = unsafe { un_app_proc_pid(p.0) };
    assert!(child_pid > 0);

    // Flood stdin from a writer thread until it blocks on zero peer credit while
    // holding the writer slot (writer_busy == 1).
    let p_addr = p.0 as usize;
    let writer_done = Arc::new(AtomicBool::new(false));
    let writer_done_t = Arc::clone(&writer_done);
    let writer_thread = thread::spawn(move || {
        let pp = p_addr as *mut UnAppProc;
        let chunk = [b'X'; 4096];
        let mut rc = UN_APP_OK;
        for _ in 0..512 {
            let mut w = 0usize;
            rc = unsafe { un_app_proc_write(pp, chunk.as_ptr(), chunk.len(), -1, &mut w) };
            if rc != UN_APP_OK {
                break;
            }
        }
        writer_done_t.store(true, Ordering::SeqCst);
        rc
    });

    // Wait until the writer slot is genuinely busy (probe with harmless SIGCONT,
    // timeout 0: returns ETIMEDOUT once writer_thread holds the slot on zero credit).
    let slot_dl = Instant::now() + Duration::from_secs(10);
    let probe_sig = CString::new("CONT").unwrap();
    loop {
        assert!(Instant::now() < slot_dl, "writer did not block on peer credit");
        let krc = unsafe { un_app_proc_kill(p.0, probe_sig.as_ptr(), 0) };
        if krc == UN_APP_ETIMEDOUT {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert!(!writer_done.load(Ordering::SeqCst));

    // Cancel while writer slot is busy (pure OP_RST path; no SIGKILL sent!).
    unsafe { un_app_proc_cancel(p.0) };

    let wrc = writer_thread.join().unwrap();
    assert_eq!(wrc, UN_APP_ECONNABORTED, "blocked writer must wake with ECONNABORTED on cancel");

    let mut buf = [0u8; 256];
    let mut ev: UnAppProcEvent = unsafe { std::mem::zeroed() };
    let rrc = unsafe { un_app_proc_read(p.0, buf.as_mut_ptr(), buf.len(), 2000, &mut ev) };
    assert_eq!(rrc, UN_APP_OK);
    assert_eq!(ev.type_, UN_PROC_EV_EXIT);
    assert_eq!(ev.end_kind, UN_PROC_END_LOST);
    drop(p);

    // From a second session, verify /proc/<child_pid> disappears within 3 s.
    let check_cmd = format!("test ! -e /proc/{child_pid}");
    let check_dl = Instant::now() + Duration::from_secs(3);
    let mut terminated = false;
    while Instant::now() < check_dl {
        let cp = spawn_simple(app.0, "/bin/sh", &["-c", &check_cmd], UN_SPAWN_PIPES, 0, 0, 5000)
            .expect("spawn check session");
        let mut cev: UnAppProcEvent = unsafe { std::mem::zeroed() };
        loop {
            assert_eq!(unsafe { un_app_proc_read(cp.0, buf.as_mut_ptr(), buf.len(), 1000, &mut cev) }, UN_APP_OK);
            if cev.type_ == UN_PROC_EV_EXIT {
                break;
            }
        }
        if cev.end_kind == UN_PROC_END_EXIT && cev.exit_code == 0 {
            terminated = true;
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert!(terminated, "child pid {child_pid} must terminate after RST-only un_app_proc_cancel");
}

#[test]
fn app_stop_during_connect_retry_and_app_free_with_live_proc() {
    // 1. un_app_stop while un_app_spawn is in connect retry (no kwbox listener) -> ECONNABORTED promptly.
    {
        let cmdline = CString::new("console=hvc0 rdinit=/bin/sh").unwrap();
        let ov = UnBootOverrides {
            initrd_mode: UN_INITRD_BUNDLED,
            initrd_data: ptr::null(),
            initrd_len: 0,
            cmdline: cmdline.as_ptr(),
            has_disks: 0,
        };
        let mut cfg = app_cfg(None, false);
        cfg.kernel.boot = &ov;
        let app = AppGuard::boot(&cfg);
        let app_addr = app.0 as usize;
        let t = thread::spawn(move || {
            spawn_simple(app_addr as *mut UnApp, "/bin/true", &[], UN_SPAWN_PIPES, 0, 0, 15_000)
        });
        thread::sleep(Duration::from_millis(150));
        let t0 = Instant::now();
        unsafe { un_app_stop(app.0) };
        let res = t.join().unwrap();
        assert!(t0.elapsed() < Duration::from_secs(2));
        let (rc, _) = res.err().expect("spawn must fail on stop");
        assert_eq!(rc, UN_APP_ECONNABORTED);
    }

    // 2. un_app_free while UnAppProc* is still live -> read sees END_LOST, proc_free safe (no UAF).
    {
        let distro = alpine_distro();
        let mut app = AppGuard::boot(&app_cfg(Some(&distro), false));
        let p = spawn_simple(app.0, "/bin/sleep", &["100"], UN_SPAWN_PIPES, 0, 0, 30_000)
            .expect("spawn /bin/sleep 100");

        // Free UnApp BEFORE freeing UnAppProc!
        unsafe { un_app_free(app.0) };
        app.0 = ptr::null_mut();

        let mut buf = [0u8; 256];
        let mut ev: UnAppProcEvent = unsafe { std::mem::zeroed() };
        let rrc = unsafe { un_app_proc_read(p.0, buf.as_mut_ptr(), buf.len(), 2000, &mut ev) };
        assert_eq!(rrc, UN_APP_OK);
        assert_eq!(ev.type_, UN_PROC_EV_EXIT);
        assert_eq!(ev.end_kind, UN_PROC_END_LOST);
        // ProcGuard drops and calls un_app_proc_free cleanly after un_app_free.
        drop(p);
    }
}

#[test]
fn validation_errors_and_missing_binary_eremote() {
    let distro = alpine_distro();
    let app = AppGuard::boot(&app_cfg(Some(&distro), false));

    // Empty file -> UN_APP_EINVAL.
    assert_eq!(spawn_simple(app.0, "", &[], UN_SPAWN_PIPES, 0, 0, 1000).err().unwrap().0, UN_APP_EINVAL);

    // Bad TERM, bad user, bad env -> UN_APP_EINVAL.
    let file_c = CString::new("/bin/true").unwrap();
    let bad_term = CString::new("bad\x01term").unwrap();
    let bad_user = CString::new("bad:user").unwrap();
    let bad_env = CString::new("NO_EQUALS").unwrap();
    let bad_env_ptrs = [bad_env.as_ptr()];
    for (term, user, env, envc, mode) in [
        (bad_term.as_ptr(), ptr::null(), ptr::null(), 0, UN_SPAWN_PTY),
        (ptr::null(), bad_user.as_ptr(), ptr::null(), 0, UN_SPAWN_PIPES),
        (ptr::null(), ptr::null(), bad_env_ptrs.as_ptr(), 1, UN_SPAWN_PIPES),
    ] {
        let cfg = UnAppSpawnConfig {
            file: file_c.as_ptr(),
            args: ptr::null(),
            argc: 0,
            env,
            envc,
            cwd: ptr::null(),
            user,
            term,
            mode,
            cols: 80,
            rows: 24,
            timeout_ms: 1000,
        };
        let mut rc = 0;
        let p = unsafe { un_app_spawn(app.0, &cfg, &mut rc, ptr::null_mut(), 0) };
        assert!(p.is_null());
        assert_eq!(rc, UN_APP_EINVAL);
    }

    // Non-existent binary -> UN_APP_EREMOTE.
    let (rc, msg) = spawn_simple(app.0, "/nonexistent-binary-xyz", &[], UN_SPAWN_PIPES, 0, 0, 30_000)
        .err()
        .expect("missing binary must fail");
    assert_eq!(rc, UN_APP_EREMOTE, "expected EREMOTE, got rc={rc} msg={msg}");

    // Bad signal name & wrong-mode control calls -> UN_APP_EINVAL.
    let p = spawn_simple(app.0, "/bin/sleep", &["10"], UN_SPAWN_PIPES, 0, 0, 30_000).unwrap();
    let bad_sig = CString::new("NOTASIG").unwrap();
    assert_eq!(unsafe { un_app_proc_kill(p.0, bad_sig.as_ptr(), 100) }, UN_APP_EINVAL);
    assert_eq!(unsafe { un_app_proc_resize(p.0, 100, 30) }, UN_APP_EINVAL);
    unsafe { un_app_proc_cancel(p.0) };
}

// ---- Mock-vsock tests for whole-frame serialization & partial-frame timeout ----

fn encode_vsock_hdr(
    src_cid: u64,
    dst_cid: u64,
    src_port: u32,
    dst_port: u32,
    len: u32,
    op: u16,
    buf_alloc: u32,
    fwd_cnt: u32,
) -> [u8; UN_VSOCK_HEADER_SIZE] {
    let mut b = [0u8; UN_VSOCK_HEADER_SIZE];
    b[0..8].copy_from_slice(&src_cid.to_le_bytes());
    b[8..16].copy_from_slice(&dst_cid.to_le_bytes());
    b[16..20].copy_from_slice(&src_port.to_le_bytes());
    b[20..24].copy_from_slice(&dst_port.to_le_bytes());
    b[24..28].copy_from_slice(&len.to_le_bytes());
    b[28..30].copy_from_slice(&UN_VSOCK_TYPE_STREAM.to_le_bytes());
    b[30..32].copy_from_slice(&op.to_le_bytes());
    b[36..40].copy_from_slice(&buf_alloc.to_le_bytes());
    b[40..44].copy_from_slice(&fwd_cnt.to_le_bytes());
    b
}

fn mock_guest_send(v: *mut UnVsock, hdr: [u8; UN_VSOCK_HEADER_SIZE], pay: &[u8]) {
    let mut mem = vec![0u8; UN_VSOCK_HEADER_SIZE + pay.len() + 16];
    mem[0..UN_VSOCK_HEADER_SIZE].copy_from_slice(&hdr);
    mem[UN_VSOCK_HEADER_SIZE..UN_VSOCK_HEADER_SIZE + pay.len()].copy_from_slice(pay);
    let rc = unsafe {
        un_vsock_send(v, mem.as_ptr(), mem.len(), 0, UN_VSOCK_HEADER_SIZE as u64, pay.len() as u32, ptr::null_mut())
    };
    assert_eq!(rc, 0);
}

fn mock_guest_recv_pkt(v: *mut UnVsock) -> Option<(u16, u32, Vec<u8>)> {
    let n = unsafe { un_vsock_rx_len(v) } as usize;
    if n == 0 {
        return None;
    }
    let mut mem = vec![0u8; n + 8];
    let mut out_len = 0u32;
    let rc = unsafe { un_vsock_recv(v, mem.as_mut_ptr(), mem.len(), 4, n as u32, &mut out_len) };
    assert_eq!(rc, 0);
    let pkt = &mem[4..4 + n];
    let src_port = u32::from_le_bytes(pkt[16..20].try_into().unwrap());
    let op = u16::from_le_bytes(pkt[30..32].try_into().unwrap());
    let pay = pkt[UN_VSOCK_HEADER_SIZE..].to_vec();
    Some((op, src_port, pay))
}

fn open_mock_session(v: *mut UnVsock, mode: c_int, peer_buf_alloc: u32) -> (ProcGuard, u32, u32) {
    let v_addr = v as usize;
    let t = thread::spawn(move || {
        let file_c = CString::new("/bin/sh").unwrap();
        let user_c = CString::new("root").unwrap();
        let cfg = UnAppSpawnConfig {
            file: file_c.as_ptr(),
            args: ptr::null(),
            argc: 0,
            env: ptr::null(),
            envc: 0,
            cwd: ptr::null(),
            user: user_c.as_ptr(),
            term: ptr::null(),
            mode,
            cols: 80,
            rows: 24,
            timeout_ms: 5000,
        };
        let mut rc = 0;
        let p = unsafe { un_kwtty_open(v_addr as *mut UnVsock, &cfg, None, ptr::null_mut(), &mut rc, ptr::null_mut(), 0) };
        assert!(!p.is_null(), "un_kwtty_open failed rc={rc}");
        p as usize
    });

    let dl = Instant::now() + Duration::from_secs(2);
    let local_port = loop {
        if let Some((op, lp, _)) = mock_guest_recv_pkt(v) {
            assert_eq!(op, UN_VSOCK_OP_REQUEST);
            break lp;
        }
        assert!(Instant::now() < dl);
        thread::sleep(Duration::from_millis(2));
    };

    // Reply OP_RESPONSE with initial credit large enough for OPEN frame.
    let resp = encode_vsock_hdr(UN_VSOCK_GUEST_CID, UN_VSOCK_HOST_CID, 1022, local_port, 0, UN_VSOCK_OP_RESPONSE, 4096, 0);
    mock_guest_send(v, resp, &[]);

    // Receive OPEN frame.
    let open_bytes = loop {
        if let Some((op, _, pay)) = mock_guest_recv_pkt(v) {
            if op == UN_VSOCK_OP_RW {
                break pay.len() as u32;
            }
        }
        assert!(Instant::now() < dl);
        thread::sleep(Duration::from_millis(2));
    };

    // Reply OPENED frame (14-byte payload) and set peer_buf_alloc to requested test credit.
    let mut opened = [0u8; 4 + 14];
    opened[0] = 1; // OPENED
    opened[2..4].copy_from_slice(&14u16.to_le_bytes());
    opened[4..6].copy_from_slice(&1u16.to_le_bytes()); // version 1
    opened[6..10].copy_from_slice(&1u32.to_le_bytes()); // features
    opened[10..14].copy_from_slice(&777u32.to_le_bytes()); // pid
    let rw = encode_vsock_hdr(
        UN_VSOCK_GUEST_CID,
        UN_VSOCK_HOST_CID,
        1022,
        local_port,
        opened.len() as u32,
        UN_VSOCK_OP_RW,
        peer_buf_alloc,
        open_bytes,
    );
    mock_guest_send(v, rw, &opened);

    let p = ProcGuard(t.join().unwrap() as *mut UnAppProc);
    (p, local_port, open_bytes)
}

#[test]
fn mock_concurrent_whole_frame_serialization_and_partial_frame_timeout() {
    // 1. Concurrent write + resize + kill under tight credit -> strictly valid non-interleaved kwtty frames.
    {
        let v = unsafe { un_vsock_new(1, 4096, None, None, ptr::null_mut()) };
        assert_eq!(unsafe { un_vsock_init(v, 3, 16384 + 44) }, 0);
        let (p, local_port, mut fwd) = open_mock_session(v, UN_SPAWN_PTY, 32);

        let p_addr = p.0 as usize;
        let t_write = thread::spawn(move || {
            let data = [b'A'; 6000];
            let mut w = 0usize;
            unsafe { un_app_proc_write(p_addr as *mut UnAppProc, data.as_ptr(), data.len(), 5000, &mut w) }
        });
        let t_resize = thread::spawn(move || {
            unsafe { un_app_proc_resize(p_addr as *mut UnAppProc, 120, 40) }
        });

        // Drain wire bytes in 32-byte credit steps until both threads finish.
        let mut wire = Vec::new();
        let dl = Instant::now() + Duration::from_secs(5);
        while !t_write.is_finished() || !t_resize.is_finished() || unsafe { un_vsock_rx_len(v) } > 0 {
            assert!(Instant::now() < dl, "timed out draining mock wire");
            if let Some((op, _, pay)) = mock_guest_recv_pkt(v) {
                if op == UN_VSOCK_OP_RW {
                    wire.extend_from_slice(&pay);
                    fwd = fwd.wrapping_add(pay.len() as u32);
                    let cu = encode_vsock_hdr(
                        UN_VSOCK_GUEST_CID, UN_VSOCK_HOST_CID, 1022, local_port, 0, UN_VSOCK_OP_CREDIT_UPDATE, 64, fwd,
                    );
                    mock_guest_send(v, cu, &[]);
                }
            } else {
                thread::sleep(Duration::from_millis(1));
            }
        }
        assert_eq!(t_write.join().unwrap(), UN_APP_OK);
        assert_eq!(t_resize.join().unwrap(), UN_APP_OK);

        // Parse every kwtty frame on the wire — no interleaving allowed!
        let mut off = 0usize;
        let mut data_bytes = 0usize;
        let mut saw_resize = false;
        while off < wire.len() {
            assert!(off + 4 <= wire.len(), "truncated frame header");
            let ft = wire[off];
            let fl = u16::from_le_bytes([wire[off + 2], wire[off + 3]]) as usize;
            assert!(off + 4 + fl <= wire.len(), "truncated frame payload");
            let pay = &wire[off + 4..off + 4 + fl];
            if ft == 2 {
                assert!(pay.iter().all(|&b| b == b'A'), "DATA payload corrupted by interleaving");
                data_bytes += fl;
            } else if ft == 3 {
                assert_eq!(fl, 8);
                assert_eq!(u16::from_le_bytes([pay[0], pay[1]]), 40);
                assert_eq!(u16::from_le_bytes([pay[2], pay[3]]), 120);
                saw_resize = true;
            } else {
                panic!("unexpected frame type {ft}");
            }
            off += 4 + fl;
        }
        assert_eq!(data_bytes, 6000);
        assert!(saw_resize);
        drop(p);
        unsafe {
            un_vsock_shutdown(v);
            un_vsock_release(v);
        }
    }

    // 2. Partial-frame timeout (mid-frame) poisons stream, sends OP_RST, rejects next write with EPIPE,
    //    and reports exact prior complete-frame bytes in *written.
    {
        // Small 4096 B host TX buffer with 0 peer credit: first 4092-byte DATA frame (4096 wire bytes)
        // fills the TX ring completely; or a 4000-byte DATA frame leaves 92 bytes free, so the next
        // 200-byte DATA frame queues 92 bytes (mid-frame!) and times out -> resets conn & poisons!
        let v = unsafe { un_vsock_new(1, 4096, None, None, ptr::null_mut()) };
        assert_eq!(unsafe { un_vsock_init(v, 3, 16384 + 44) }, 0);
        let (p, _, _) = open_mock_session(v, UN_SPAWN_PIPES, 0);

        // Fill 4004 bytes of the 4096 B TX ring (1 complete 4000-byte DATA frame).
        let buf1 = [b'B'; 4000];
        let mut w1 = 0usize;
        assert_eq!(unsafe { un_app_proc_write(p.0, buf1.as_ptr(), buf1.len(), 200, &mut w1) }, UN_APP_OK);
        assert_eq!(w1, 4000);

        // Next 200-byte DATA frame (204 wire bytes) only fits 92 bytes -> mid-frame timeout!
        let buf2 = [b'C'; 200];
        let mut w2 = 999usize;
        let rc2 = unsafe { un_app_proc_write(p.0, buf2.as_ptr(), buf2.len(), 50, &mut w2) };
        assert_eq!(rc2, UN_APP_ETIMEDOUT);
        assert_eq!(w2, 0, "mid-frame poisoned frame must not count as accepted payload");

        // Stream is poisoned: subsequent write fails with EPIPE, and OP_RST was queued.
        let rc3 = unsafe { un_app_proc_write(p.0, b"x".as_ptr(), 1, 50, ptr::null_mut()) };
        assert_eq!(rc3, UN_APP_EPIPE);

        let mut saw_rst = false;
        while let Some((op, _, _)) = mock_guest_recv_pkt(v) {
            if op == UN_VSOCK_OP_RST {
                saw_rst = true;
            }
        }
        assert!(saw_rst, "mid-frame timeout must send OP_RST");

        // Reader observes UN_PROC_END_LOST.
        let mut rbuf = [0u8; 64];
        let mut ev: UnAppProcEvent = unsafe { std::mem::zeroed() };
        assert_eq!(unsafe { un_app_proc_read(p.0, rbuf.as_mut_ptr(), rbuf.len(), 500, &mut ev) }, UN_APP_OK);
        assert_eq!(ev.type_, UN_PROC_EV_EXIT);
        assert_eq!(ev.end_kind, UN_PROC_END_LOST);

        drop(p);
        unsafe {
            un_vsock_shutdown(v);
            un_vsock_release(v);
        }
    }
}
