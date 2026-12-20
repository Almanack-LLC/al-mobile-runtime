//! Task 4.5: `unkernel-native` macOS CLI end-to-end tests.

use std::ffi::{c_int, c_void};
use std::io::{Read, Write};
use std::os::fd::FromRawFd;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_unkernel-native")
}

fn read_until_pipe(reader: &mut impl Read, acc: &mut String, from: usize, needle: &str, secs: u64) -> usize {
    let deadline = Instant::now() + Duration::from_secs(secs);
    let mut buf = [0u8; 4096];
    loop {
        if let Some(i) = acc[from.min(acc.len())..].find(needle) {
            return from + i + needle.len();
        }
        assert!(Instant::now() < deadline, "timeout waiting for {needle:?}; stdout:\n{acc}");
        let n = reader.read(&mut buf).unwrap();
        if n == 0 {
            panic!("EOF before {needle:?}; stdout:\n{acc}");
        }
        acc.push_str(&String::from_utf8_lossy(&buf[..n]));
    }
}

fn make_filled_pipe() -> (c_int, c_int) {
    let mut fds = [0 as c_int; 2];
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
    // Set O_NONBLOCK on write end to fill the kernel pipe buffer completely.
    unsafe {
        let fl = libc::fcntl(fds[1], libc::F_GETFL);
        assert!(fl >= 0);
        assert_eq!(libc::fcntl(fds[1], libc::F_SETFL, fl | libc::O_NONBLOCK), 0);
        let chunk = [b'X'; 4096];
        loop {
            let n = libc::write(fds[1], chunk.as_ptr().cast::<c_void>(), chunk.len());
            if n <= 0 {
                break;
            }
        }
        // Restore blocking mode on write end so child's stderr write(2) genuinely blocks.
        assert_eq!(libc::fcntl(fds[1], libc::F_SETFL, fl), 0);
    }
    (fds[0], fds[1])
}

#[test]
fn piped_acceptance_recipe_dsr_uname_and_poweroff() {
    let mut child = Command::new(bin())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut out = String::new();

    let at = read_until_pipe(&mut stdout, &mut out, 0, "Welcome to Alpine Linux", 60);
    let at = read_until_pipe(&mut stdout, &mut out, at, "\x1b[6n", 30);
    stdin.write_all(b"\x1b[1;1R").unwrap();
    stdin.write_all(b"uname -a\n").unwrap();
    stdin.flush().unwrap();
    let _at = read_until_pipe(&mut stdout, &mut out, at, "aarch64", 30);

    stdin.write_all(b"poweroff\n").unwrap();
    stdin.flush().unwrap();

    let mut rest = String::new();
    let _ = stdout.read_to_string(&mut rest);
    let mut err = String::new();
    let _ = child.stderr.take().unwrap().read_to_string(&mut err);
    let status = child.wait().unwrap();

    assert_eq!(status.code(), Some(0), "stderr:\n{err}");
    assert!(err.contains("[host] kernel exited:"), "missing final line; stderr:\n{err}");
}

#[test]
fn scripted_mode_runs_pauses_in_order_and_beats_tty() {
    let output = Command::new(bin())
        .args([
            "--timeout",
            "15",
            "--input-delay",
            "0.5",
            "--input",
            "\x1b[1;1R{0.3}echo STEP1\\n{0.3}echo STEP2\\n{0.3}poweroff\\n",
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "stderr:\n{stderr}\nstdout:\n{stdout}");
    let p1 = stdout.find("STEP1").expect("STEP1 missing");
    let p2 = stdout.find("STEP2").expect("STEP2 missing");
    assert!(p1 < p2, "STEP1 must appear before STEP2");

    // Scripted mode also beats a pty (stdin is a TTY, but --input still runs).
    let mut master: c_int = -1;
    let mut slave: c_int = -1;
    assert_eq!(
        unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) },
        0
    );
    let child = Command::new(bin())
        .args([
            "--timeout",
            "15",
            "--input-delay",
            "0.5",
            "--input",
            "\x1b[1;1R{0.3}echo FROM-SCRIPT\\n{0.3}poweroff\\n",
        ])
        .stdin(unsafe { Stdio::from_raw_fd(slave) })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let out = child.wait_with_output().unwrap();
    unsafe { libc::close(master) };
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "stderr:\n{stderr}");
    assert!(stdout.contains("FROM-SCRIPT"), "stdout:\n{stdout}");
}

#[test]
fn timeout_with_stdin_left_open_exits_124() {
    let t0 = Instant::now();
    let mut child = Command::new(bin())
        .args(["--timeout", "2"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _keep_stdin_open = child.stdin.take().unwrap();
    let out = child.wait_with_output().unwrap();
    let elapsed = t0.elapsed();
    assert_eq!(out.status.code(), Some(124), "stderr:\n{}", String::from_utf8_lossy(&out.stderr));
    assert!(elapsed < Duration::from_millis(4500), "took too long: {elapsed:?}");
}

#[test]
fn timeout_with_stalled_stdout_and_genuinely_stalled_stderr_exits_124() {
    // Part A: stdout held open and unread during a flood.
    let t0 = Instant::now();
    let mut child = Command::new(bin())
        .args([
            "--timeout",
            "3",
            "--input",
            "{0.5}\x1b[1;1R{0.2}seq 1 100000000\\n",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _stalled_stdout = child.stdout.take().unwrap();
    let status = child.wait().unwrap();
    let elapsed = t0.elapsed();
    assert_eq!(status.code(), Some(124));
    assert!(elapsed < Duration::from_secs(6), "stalled stdout took {elapsed:?}");

    // Part B: BOTH stdout and a pre-filled (genuinely stalled) stderr pipe held open unread.
    let (err_rd, err_wr) = make_filled_pipe();
    let t1 = Instant::now();
    let mut child2 = Command::new(bin())
        .args([
            "--timeout",
            "2",
            "--input",
            "{0.5}\x1b[1;1R{0.2}seq 1 100000000\\n",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(unsafe { Stdio::from_raw_fd(err_wr) })
        .spawn()
        .unwrap();
    let _stalled_stdout2 = child2.stdout.take().unwrap();
    let status2 = child2.wait().unwrap();
    let elapsed2 = t1.elapsed();
    unsafe { libc::close(err_rd) };
    assert_eq!(status2.code(), Some(124));
    assert!(elapsed2 < Duration::from_millis(5500), "stalled stdout+stderr took {elapsed2:?}");
}

#[test]
fn terminal_restored_under_sigterm_and_ctrl_bracket_on_pty() {
    for mode in ["sigterm", "ctrl_bracket"] {
        let mut master: c_int = -1;
        let mut slave: c_int = -1;
        assert_eq!(
            unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) },
            0
        );
        let mut saved: libc::termios = unsafe { std::mem::zeroed() };
        assert_eq!(unsafe { libc::tcgetattr(slave, &mut saved) }, 0);
        let saved_fl = unsafe { libc::fcntl(slave, libc::F_GETFL) };
        assert!(saved_fl >= 0);

        let slave_dup = unsafe { libc::dup(slave) };
        assert!(slave_dup >= 0);
        let mut child = Command::new(bin())
            .stdin(unsafe { Stdio::from_raw_fd(slave_dup) })
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();

        // Poll tcgetattr until raw mode is active (ICANON cleared).
        let raw_deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let mut cur: libc::termios = unsafe { std::mem::zeroed() };
            assert_eq!(unsafe { libc::tcgetattr(slave, &mut cur) }, 0);
            if (cur.c_lflag & libc::ICANON) == 0 {
                break;
            }
            assert!(Instant::now() < raw_deadline, "raw mode never took effect ({mode})");
            thread::sleep(Duration::from_millis(10));
        }

        if mode == "sigterm" {
            assert_eq!(unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) }, 0);
        } else {
            let ctrl_rb: u8 = 29;
            assert_eq!(unsafe { libc::write(master, (&ctrl_rb as *const u8).cast::<c_void>(), 1) }, 1);
        }

        let status = child.wait().unwrap();
        assert_eq!(status.code(), Some(0), "mode={mode}");

        let mut after: libc::termios = unsafe { std::mem::zeroed() };
        assert_eq!(unsafe { libc::tcgetattr(slave, &mut after) }, 0);
        let after_fl = unsafe { libc::fcntl(slave, libc::F_GETFL) };
        unsafe {
            libc::close(slave);
            libc::close(master);
        }

        assert_eq!(after.c_iflag, saved.c_iflag, "c_iflag mismatch ({mode})");
        assert_eq!(after.c_oflag, saved.c_oflag, "c_oflag mismatch ({mode})");
        assert_eq!(after.c_cflag, saved.c_cflag, "c_cflag mismatch ({mode})");
        // macOS tty driver may set the transient kernel state bit PENDIN when
        // restoring ICANON; compare all non-state lflag bits.
        assert_eq!(
            after.c_lflag & !libc::PENDIN,
            saved.c_lflag & !libc::PENDIN,
            "c_lflag mismatch ({mode})"
        );
        assert_eq!(after.c_cc, saved.c_cc, "c_cc mismatch ({mode})");
        assert_eq!(after_fl, saved_fl, "stdin file-status flags changed ({mode})");
    }
}

#[test]
fn stalled_stdout_when_guest_exits_finishes_with_status_0() {
    let t0 = Instant::now();
    let mut child = Command::new(bin())
        .args([
            "--input",
            "{0.5}\x1b[1;1R{0.2}seq 1 50000; poweroff\\n",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stalled_stdout = child.stdout.take().unwrap();
    let status = child.wait().unwrap();
    let elapsed = t0.elapsed();
    // Drain after exit.
    let mut sink = Vec::new();
    let _ = stalled_stdout.read_to_end(&mut sink);
    assert_eq!(status.code(), Some(0));
    assert!(elapsed < Duration::from_secs(10), "took {elapsed:?}");
}

#[test]
fn closed_stdout_early_ignores_sigpipe_and_exits_0() {
    let mut child = Command::new(bin())
        .args([
            "--timeout",
            "15",
            "--input",
            "{0.5}\x1b[1;1R{0.2}uname -a; poweroff\\n",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Close our end of stdout immediately.
    drop(child.stdout.take().unwrap());
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "stderr:\n{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn usage_errors_and_bad_boot_configs_exit_1() {
    // Unsupported option.
    let out = Command::new(bin()).args(["--net-wisp", "ws://127.0.0.1"]).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("not supported by unkernel-native (N1)"));

    // --mem 11 fails initrd placement.
    let out = Command::new(bin()).args(["--mem", "11"]).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("not enough memory for the"));

    // Missing --distro FILE.
    let out = Command::new(bin()).args(["--distro", "/nonexistent/alpine.erofs"]).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--distro: no file"));

    // Invalid digits-and-dots pause token in --input exits 1.
    let out = Command::new(bin()).args(["--input", "{1.2.3}uname -a\\n"]).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("invalid pause"));
}

#[test]
fn initrd_none_with_distro_alpine_uses_js_ro_cmdline() {
    let out = Command::new(bin())
        .args(["--initrd", "none", "--distro", "alpine", "--timeout", "2"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stdout.contains("root=/dev/wda ro"),
        "expected root=/dev/wda ro in kernel log; code={:?}\nstdout:\n{stdout}\nstderr:\n{stderr}",
        out.status.code()
    );
}
