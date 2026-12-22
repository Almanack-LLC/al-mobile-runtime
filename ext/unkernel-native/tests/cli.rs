//! Task 4.5: `unkernel-native` macOS CLI end-to-end tests.
//! Every blocking pipe read and child wait is bounded by a deadline so a
//! regression fails fast instead of hanging CI.

use std::ffi::{c_int, c_void};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::process::{Child, ChildStdout, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_unkernel-native")
}

/// Owns a spawned `Child` and ensures it is killed and reaped on drop (e.g. if
/// a handshake read panics before `wait_with_deadline` runs).
struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn new(child: Child) -> Self {
        Self(Some(child))
    }
    fn as_mut(&mut self) -> &mut Child {
        self.0.as_mut().expect("child already taken")
    }
    fn wait_deadline(&mut self, limit: Duration, label: &str) -> ExitStatus {
        wait_with_deadline(self.as_mut(), limit, label)
    }
    fn wait_output_deadline(mut self, limit: Duration, label: &str) -> (ExitStatus, String, String) {
        wait_with_output_deadline(self.0.take().expect("child already taken"), limit, label)
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut c) = self.0.take() {
            if matches!(c.try_wait(), Ok(None)) {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }
}

/// Polls `stdout` with the remaining deadline before every `read(2)` so the
/// test never blocks past `secs`.
fn read_until_pipe(stdout: &mut ChildStdout, acc: &mut String, from: usize, needle: &str, secs: u64) -> usize {
    let deadline = Instant::now() + Duration::from_secs(secs);
    let fd = stdout.as_raw_fd();
    let mut buf = [0u8; 4096];
    loop {
        if let Some(i) = acc[from.min(acc.len())..].find(needle) {
            return from + i + needle.len();
        }
        let now = Instant::now();
        assert!(now < deadline, "timeout waiting for {needle:?}; stdout:\n{acc}");
        let rem_ms = (deadline - now).as_millis().min(c_int::MAX as u128) as c_int;
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let prc = unsafe { libc::poll(&mut pfd, 1, rem_ms) };
        if prc < 0 {
            let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            if err == libc::EINTR {
                continue;
            }
            panic!("poll failed: {err}");
        }
        if prc == 0 {
            panic!("timeout waiting for {needle:?}; stdout:\n{acc}");
        }
        let n = stdout.read(&mut buf).unwrap();
        if n == 0 {
            panic!("EOF before {needle:?}; stdout:\n{acc}");
        }
        acc.push_str(&String::from_utf8_lossy(&buf[..n]));
    }
}

/// Waits for `child` up to `limit`; on timeout kills and reaps it, then panics.
fn wait_with_deadline(child: &mut Child, limit: Duration, label: &str) -> ExitStatus {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(st) = child.try_wait().unwrap() {
            return st;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("{label}: child did not exit within {limit:?} (killed)");
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// Drains piped stdout/stderr on helper threads while bounding `child` exit
/// with `wait_with_deadline`.
fn wait_with_output_deadline(mut child: Child, limit: Duration, label: &str) -> (ExitStatus, String, String) {
    let out_handle = child.stdout.take().map(|mut s| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).into_owned()
        })
    });
    let err_handle = child.stderr.take().map(|mut s| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).into_owned()
        })
    });
    let status = wait_with_deadline(&mut child, limit, label);
    let stdout = out_handle.map_or_else(String::new, |h| h.join().unwrap_or_default());
    let stderr = err_handle.map_or_else(String::new, |h| h.join().unwrap_or_default());
    (status, stdout, stderr)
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
    let mut child = ChildGuard::new(
        Command::new(bin())
            .args(["--timeout", "120"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut stdin = child.as_mut().stdin.take().unwrap();
    let mut stdout = child.as_mut().stdout.take().unwrap();
    let mut stderr = child.as_mut().stderr.take().unwrap();
    let mut out = String::new();

    let at = read_until_pipe(&mut stdout, &mut out, 0, "Welcome to Alpine Linux", 60);
    let at = read_until_pipe(&mut stdout, &mut out, at, "\x1b[6n", 30);
    stdin.write_all(b"\x1b[1;1R").unwrap();
    stdin.write_all(b"uname -a\n").unwrap();
    stdin.flush().unwrap();
    let _at = read_until_pipe(&mut stdout, &mut out, at, "aarch64", 30);

    stdin.write_all(b"poweroff\n").unwrap();
    stdin.flush().unwrap();

    // Drain remaining stdout/stderr on helper threads so wait_with_deadline cannot block.
    let out_t = thread::spawn(move || {
        let mut rest = Vec::new();
        let _ = stdout.read_to_end(&mut rest);
    });
    let err_t = thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr.read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    });
    let status = child.wait_deadline(Duration::from_secs(15), "piped acceptance poweroff");
    let _ = out_t.join();
    let err = err_t.join().unwrap_or_default();

    assert_eq!(status.code(), Some(0), "stderr:\n{err}");
    assert!(err.contains("[host] kernel exited:"), "missing final line; stderr:\n{err}");
}

#[test]
fn scripted_mode_runs_pauses_in_order_and_beats_tty() {
    let child = ChildGuard::new(
        Command::new(bin())
            .args([
                "--timeout",
                "15",
                "--input-delay",
                "0.5",
                "--input",
                "\x1b[1;1R{0.3}echo STEP1\\n{0.3}echo STEP2\\n{0.3}poweroff\\n",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let (status, stdout, stderr) = child.wait_output_deadline(Duration::from_secs(20), "scripted pauses");
    assert_eq!(status.code(), Some(0), "stderr:\n{stderr}\nstdout:\n{stdout}");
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
    let child = ChildGuard::new(
        Command::new(bin())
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
            .unwrap(),
    );
    let (status, stdout, stderr) = child.wait_output_deadline(Duration::from_secs(20), "scripted beats pty");
    unsafe { libc::close(master) };
    assert_eq!(status.code(), Some(0), "stderr:\n{stderr}");
    assert!(stdout.contains("FROM-SCRIPT"), "stdout:\n{stdout}");
}

#[test]
fn timeout_with_stdin_left_open_exits_124() {
    let t0 = Instant::now();
    let mut child = ChildGuard::new(
        Command::new(bin())
            .args(["--timeout", "2"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let _keep_stdin_open = child.as_mut().stdin.take().unwrap();
    let (status, _stdout, stderr) =
        child.wait_output_deadline(Duration::from_millis(4500), "timeout with open stdin");
    let elapsed = t0.elapsed();
    assert_eq!(status.code(), Some(124), "stderr:\n{stderr}");
    assert!(elapsed < Duration::from_millis(4500), "took too long: {elapsed:?}");
}

#[test]
fn timeout_with_stalled_stdout_and_genuinely_stalled_stderr_exits_124() {
    // Part A: stdout held open and unread during a flood.
    let t0 = Instant::now();
    let mut child = ChildGuard::new(
        Command::new(bin())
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
            .unwrap(),
    );
    let _stalled_stdout = child.as_mut().stdout.take().unwrap();
    let status = child.wait_deadline(Duration::from_secs(6), "timeout stalled stdout");
    let elapsed = t0.elapsed();
    assert_eq!(status.code(), Some(124));
    assert!(elapsed < Duration::from_secs(6), "stalled stdout took {elapsed:?}");

    // Part B: BOTH stdout and a pre-filled (genuinely stalled) stderr pipe held open unread.
    let (err_rd, err_wr) = make_filled_pipe();
    let t1 = Instant::now();
    let mut child2 = ChildGuard::new(
        Command::new(bin())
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
            .unwrap(),
    );
    let _stalled_stdout2 = child2.as_mut().stdout.take().unwrap();
    let status2 = child2.wait_deadline(Duration::from_millis(5500), "timeout stalled stdout+stderr");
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
        let mut child = ChildGuard::new(
            Command::new(bin())
                .stdin(unsafe { Stdio::from_raw_fd(slave_dup) })
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );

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
            assert_eq!(unsafe { libc::kill(child.as_mut().id() as libc::pid_t, libc::SIGTERM) }, 0);
        } else {
            let ctrl_rb: u8 = 29;
            assert_eq!(unsafe { libc::write(master, (&ctrl_rb as *const u8).cast::<c_void>(), 1) }, 1);
        }

        let status = child.wait_deadline(Duration::from_secs(10), mode);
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
    let mut child = ChildGuard::new(
        Command::new(bin())
            .args([
                "--input",
                "{0.5}\x1b[1;1R{0.2}seq 1 50000; poweroff\\n",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut stalled_stdout = child.as_mut().stdout.take().unwrap();
    let status = child.wait_deadline(Duration::from_secs(10), "stalled stdout guest exit");
    let elapsed = t0.elapsed();
    // Drain after exit.
    let mut sink = Vec::new();
    let _ = stalled_stdout.read_to_end(&mut sink);
    assert_eq!(status.code(), Some(0));
    assert!(elapsed < Duration::from_secs(10), "took {elapsed:?}");
}

#[test]
fn closed_stdout_early_ignores_sigpipe_and_exits_0() {
    let mut child = ChildGuard::new(
        Command::new(bin())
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
            .unwrap(),
    );
    // Close our end of stdout immediately.
    drop(child.as_mut().stdout.take().unwrap());
    let (status, _stdout, stderr) =
        child.wait_output_deadline(Duration::from_secs(20), "closed stdout early");
    assert_eq!(status.code(), Some(0), "stderr:\n{stderr}");
}

#[test]
fn usage_errors_and_bad_boot_configs_exit_1() {
    let run = |args: &[&str]| {
        let child = ChildGuard::new(
            Command::new(bin())
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        child.wait_output_deadline(Duration::from_secs(10), "usage error")
    };

    // Unsupported option.
    let (st, _, err) = run(&["--net-wisp", "ws://127.0.0.1"]);
    assert_eq!(st.code(), Some(1));
    assert!(err.contains("not supported by unkernel-native (N1)"));

    // --mem 11 fails initrd placement.
    let (st, _, err) = run(&["--mem", "11"]);
    assert_eq!(st.code(), Some(1));
    assert!(err.contains("not enough memory for the"));

    // Missing --distro FILE.
    let (st, _, err) = run(&["--distro", "/nonexistent/alpine.erofs"]);
    assert_eq!(st.code(), Some(1));
    assert!(err.contains("--distro: no file"));

    // Invalid digits-and-dots pause token in --input exits 1.
    let (st, _, err) = run(&["--input", "{1.2.3}uname -a\\n"]);
    assert_eq!(st.code(), Some(1));
    assert!(err.contains("invalid pause"));

    // Oversized finite --timeout exits 1 without panicking.
    let (st, _, err) = run(&["--timeout", "1e30"]);
    assert_eq!(st.code(), Some(1));
    assert!(err.contains("out of range") || err.contains("clock range"), "stderr:\n{err}");

    // Oversized digits-only pause token exits 1 without panicking.
    let huge_digits = format!("{{{}}}uname -a\\n", "9".repeat(400));
    let (st, _, err) = run(&["--input", &huge_digits]);
    assert_eq!(st.code(), Some(1));
    assert!(err.contains("invalid pause") || err.contains("out of range"), "stderr:\n{err}");

    // Two large finite pauses whose sum overflows exits 1 without panicking.
    let (st, _, err) = run(&["--input", "{10000000000000000000}{10000000000000000000}uname -a\\n"]);
    assert_eq!(st.code(), Some(1));
    assert!(err.contains("overflow") || err.contains("clock range") || err.contains("out of range"), "stderr:\n{err}");
}

#[test]
fn initrd_none_with_distro_alpine_uses_js_ro_cmdline() {
    let child = ChildGuard::new(
        Command::new(bin())
            .args(["--initrd", "none", "--distro", "alpine", "--timeout", "2"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let (status, stdout, stderr) =
        child.wait_output_deadline(Duration::from_secs(6), "initrd none distro alpine");
    assert!(
        stdout.contains("root=/dev/wda ro"),
        "expected root=/dev/wda ro in kernel log; code={:?}\nstdout:\n{stdout}\nstderr:\n{stderr}",
        status.code()
    );
}

#[test]
fn run_subcommand_uname_and_stdout_stderr_exit_status() {
    // 1. Task 4.3 check 2: `unkernel-native run -- uname -a` -> aarch64, empty stderr, exit 0.
    let child = ChildGuard::new(
        Command::new(bin())
            .args(["run", "--", "uname", "-a"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let (status, stdout, stderr) =
        child.wait_output_deadline(Duration::from_secs(30), "run -- uname -a");
    assert_eq!(status.code(), Some(0), "stderr:\n{stderr}");
    assert!(stdout.contains("aarch64"), "expected aarch64 in stdout:\n{stdout}");
    assert!(stderr.is_empty(), "run mode stderr must be pure (empty), got:\n{stderr}");

    // 2. Separate stdout/stderr and non-zero exit code propagation.
    let child2 = ChildGuard::new(
        Command::new(bin())
            .args(["run", "--", "sh", "-c", "echo out; echo err >&2; exit 42"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let (st2, out2, err2) =
        child2.wait_output_deadline(Duration::from_secs(30), "run -- stdout/stderr/42");
    assert_eq!(st2.code(), Some(42));
    assert_eq!(out2, "out\n");
    assert_eq!(err2, "err\n");
}

#[test]
fn run_subcommand_stdin_left_open_and_stalled_pipes() {
    // 1. Stdin left open while CMD exits -> exits 0 promptly without hanging.
    {
        let mut child = ChildGuard::new(
            Command::new(bin())
                .args(["run", "--", "true"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let _keep_stdin_open = child.as_mut().stdin.take().unwrap();
        let (st, out, err) = child.wait_output_deadline(Duration::from_secs(30), "run stdin open");
        assert_eq!(st.code(), Some(0), "out={out:?} err={err:?}");
    }

    // 2. Small output within 256 KiB queue with PREFILLED stdout pipe (fd 1 genuinely blocks)
    //    -> EXIT(7) reached, CLI exits 7 within deadline D via _exit(7).
    {
        let mut pfds = [0 as c_int; 2];
        assert_eq!(unsafe { libc::pipe(pfds.as_mut_ptr()) }, 0);
        let (rd, wr) = (pfds[0], pfds[1]);
        unsafe {
            let fl = libc::fcntl(wr, libc::F_GETFL);
            assert!(fl >= 0);
            assert_eq!(libc::fcntl(wr, libc::F_SETFL, fl | libc::O_NONBLOCK), 0);
            let fill = [b'Z'; 4096];
            loop {
                let n = libc::write(wr, fill.as_ptr().cast::<c_void>(), fill.len());
                if n <= 0 {
                    break;
                }
            }
            // Restore blocking mode on wr before handing to child stdout.
            assert_eq!(libc::fcntl(wr, libc::F_SETFL, fl), 0);
        }
        let t0 = Instant::now();
        let mut child = ChildGuard::new(
            Command::new(bin())
                .args(["run", "--", "sh", "-c", "echo hi; exit 7"])
                .stdin(Stdio::null())
                .stdout(unsafe { Stdio::from_raw_fd(wr) })
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let st = child.wait_deadline(Duration::from_secs(30), "run prefilled stdout exit 7");
        let elapsed = t0.elapsed();
        unsafe { libc::close(rd) };
        assert_eq!(st.code(), Some(7), "expected exit 7 via D + _exit, elapsed={elapsed:?}");
        assert!(elapsed < Duration::from_secs(10), "prefilled stdout exit 7 took too long: {elapsed:?}");
    }

    // 2b. Guest ends mid-command (`poweroff -f`): queued stdout ("bye\n") is preserved
    //     and drained before exit (not discarded by aborting output queues).
    {
        let child = ChildGuard::new(
            Command::new(bin())
                .args(["run", "--user", "root", "--", "sh", "-c", "echo bye; poweroff -f"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let (st, out, err) =
            child.wait_output_deadline(Duration::from_secs(30), "run guest ended preserves output");
        assert_eq!(st.code(), Some(255), "out={out:?} err={err:?}");
        assert!(out.contains("bye\n"), "queued output before guest halt was lost: out={out:?}");
    }

    // 3. Output far beyond 256 KiB queue + pipe capacity (2 MiB) with unread stdout + --timeout 2
    //    -> lossless backpressure stalls command, timeout exits 124 within timeout + 4 s.
    {
        let t0 = Instant::now();
        let mut child = ChildGuard::new(
            Command::new(bin())
                .args(["run", "--timeout", "2", "--", "sh", "-c", "yes | head -c 2097152"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let _stalled_stdout = child.as_mut().stdout.take().unwrap();
        let st = child.wait_deadline(Duration::from_secs(7), "run 2MiB stalled stdout timeout");
        let elapsed = t0.elapsed();
        assert_eq!(st.code(), Some(124), "elapsed={elapsed:?}");
        assert!(elapsed < Duration::from_secs(6), "took {elapsed:?}");
    }

    // 4. Stalled peer credit + stdin flooding on --timeout 2 -> exits 124 within timeout + 4 s.
    {
        let t0 = Instant::now();
        let mut child = ChildGuard::new(
            Command::new(bin())
                .args(["run", "--timeout", "2", "--", "sleep", "100"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let mut stdin = child.as_mut().stdin.take().unwrap();
        let stop_pump = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_pump_t = std::sync::Arc::clone(&stop_pump);
        let pumper = thread::spawn(move || {
            let chunk = [b'P'; 4096];
            while !stop_pump_t.load(std::sync::atomic::Ordering::Relaxed) {
                if stdin.write_all(&chunk).is_err() {
                    break;
                }
            }
        });
        let st = child.wait_deadline(Duration::from_secs(7), "run stdin flood sleep 100 timeout");
        let elapsed = t0.elapsed();
        stop_pump.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = pumper.join();
        assert_eq!(st.code(), Some(124), "elapsed={elapsed:?}");
        assert!(elapsed < Duration::from_secs(6), "took {elapsed:?}");
    }
}
