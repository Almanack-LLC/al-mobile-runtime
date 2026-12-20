//! `unkernel-native` macOS CLI built on the C-ABI app API (`c/un_app.{h,c}`,
//! design D9, task 4.5).

use std::collections::VecDeque;
use std::env;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fs;
use std::path::{Path, PathBuf};
use std::process;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use unkernel_native::ffi::*;

const USAGE: &str = "\
Usage: unkernel-native [--distro alpine|none|FILE] [--overlay FILE]
       [--initrd none|FILE] [--append \"cmdline\"] [--mem MiB]
       [--size COLSxROWS] [--timeout seconds] [--input \"text\"]
       [--input-delay seconds] [--no-jit] [--no-net] [--no-vsock]

Interactive when stdin is a TTY (raw mode; Ctrl-] quits).
Exit codes: guest halt code (0/1/2), 124 --timeout, 253 panic, 254 trap, 255 fatal.";

static SIG_PIPE_WR: AtomicI32 = AtomicI32::new(-1);
static TERMIOS_SAVED: AtomicBool = AtomicBool::new(false);
static mut SAVED_TERMIOS: libc::termios = unsafe { std::mem::zeroed() };

extern "C" fn restore_terminal() {
    if TERMIOS_SAVED.swap(false, Ordering::SeqCst) {
        unsafe {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw const SAVED_TERMIOS);
        }
    }
}

extern "C" fn on_signal(sig: c_int) {
    let fd = SIG_PIPE_WR.load(Ordering::Relaxed);
    if fd >= 0 {
        let b: u8 = if sig == libc::SIGWINCH { b'W' } else { b'Q' };
        unsafe {
            let _ = libc::write(fd, (&b as *const u8).cast::<c_void>(), 1);
        }
    }
}

unsafe extern "C" fn on_app_end(ctx: *mut c_void) {
    let fd = ctx as isize as c_int;
    if fd >= 0 {
        let b: u8 = b'E';
        unsafe {
            let _ = libc::write(fd, (&b as *const u8).cast::<c_void>(), 1);
        }
    }
}

fn make_pipe(nonblock_rd: bool, nonblock_wr: bool) -> Result<(c_int, c_int), String> {
    let mut fds = [0 as c_int; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(format!("pipe failed: {}", std::io::Error::last_os_error()));
    }
    for (fd, nb) in [(fds[0], nonblock_rd), (fds[1], nonblock_wr)] {
        unsafe {
            let _ = libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            if nb {
                let fl = libc::fcntl(fd, libc::F_GETFL);
                if fl >= 0 {
                    let _ = libc::fcntl(fd, libc::F_SETFL, fl | libc::O_NONBLOCK);
                }
            }
        }
    }
    Ok((fds[0], fds[1]))
}

fn drain_pipe_nonblock(fd: c_int, buf: &mut [u8]) -> usize {
    let mut total = 0;
    loop {
        let n = unsafe { libc::read(fd, buf[total..].as_mut_ptr().cast::<c_void>(), buf.len() - total) };
        if n > 0 {
            total += n as usize;
            if total == buf.len() {
                break;
            }
        } else {
            break;
        }
    }
    total
}

fn write_all_fd(fd: c_int, mut data: &[u8]) -> Result<(), i32> {
    while !data.is_empty() {
        let n = unsafe { libc::write(fd, data.as_ptr().cast::<c_void>(), data.len()) };
        if n > 0 {
            data = &data[n as usize..];
        } else if n < 0 {
            let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO);
            if err == libc::EINTR {
                continue;
            }
            return Err(err);
        } else {
            return Err(libc::EIO);
        }
    }
    Ok(())
}

fn query_stdout_winsize() -> Option<(u32, u32)> {
    if unsafe { libc::isatty(libc::STDOUT_FILENO) } != 1 {
        return None;
    }
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    if unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut ws) } == 0
        && ws.ws_col > 0
        && ws.ws_row > 0
    {
        Some((ws.ws_col as u32, ws.ws_row as u32))
    } else {
        None
    }
}

#[derive(Clone, Debug)]
enum DistroArg {
    Default,
    Alpine,
    None,
    File(PathBuf),
}

#[derive(Clone, Debug)]
enum InitrdArg {
    Bundled,
    None,
    File(PathBuf),
}

struct ScheduledInput {
    at: Duration,
    bytes: Vec<u8>,
}

struct CliOpts {
    distro: DistroArg,
    overlay: Option<PathBuf>,
    initrd: InitrdArg,
    append: Option<String>,
    mem_mib: u32,
    size: Option<(u32, u32)>,
    timeout: Option<Duration>,
    input: Option<Vec<ScheduledInput>>,
}

fn parse_size(s: &str) -> Result<(u32, u32), String> {
    let (c, r) = s
        .split_once('x')
        .or_else(|| s.split_once('X'))
        .ok_or_else(|| format!("--size: expected COLSxROWS, got {s:?}"))?;
    let cols: u32 = c.parse().map_err(|_| format!("--size: invalid cols {c:?}"))?;
    let rows: u32 = r.parse().map_err(|_| format!("--size: invalid rows {r:?}"))?;
    if cols == 0 || rows == 0 {
        return Err("--size: cols and rows must be positive".into());
    }
    Ok((cols, rows))
}

fn parse_input_script(raw: &str, delay_secs: f64) -> Result<Vec<ScheduledInput>, String> {
    if !delay_secs.is_finite() || delay_secs < 0.0 {
        return Err("--input-delay must be a non-negative number".into());
    }
    // Replace \n with LF and ^C with ETX (0x03), matching cli.mjs:716.
    let mut expanded = String::with_capacity(raw.len());
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' && i + 1 < chars.len() && chars[i + 1] == 'n' {
            expanded.push('\n');
            i += 2;
        } else if chars[i] == '^' && i + 1 < chars.len() && chars[i + 1] == 'C' {
            expanded.push('\x03');
            i += 2;
        } else {
            expanded.push(chars[i]);
            i += 1;
        }
    }

    let mut steps = Vec::new();
    let mut at = Duration::try_from_secs_f64(delay_secs)
        .map_err(|_| "--input-delay: duration out of range".to_string())?;
    let mut cur = expanded.as_str();
    while !cur.is_empty() {
        if let Some(open) = cur.find('{') {
            if open > 0 {
                steps.push(ScheduledInput {
                    at,
                    bytes: cur[..open].as_bytes().to_vec(),
                });
            }
            let rest = &cur[open + 1..];
            if let Some(close) = rest.find('}') {
                let tok = &rest[..close];
                let is_unsupported_tok = tok == "sync"
                    || tok.starts_with("fb=")
                    || tok.starts_with("save=")
                    || tok.starts_with("suspend=")
                    || tok.starts_with("key=")
                    || tok.starts_with("rel=")
                    || tok.starts_with("btn=")
                    || tok.starts_with("wheel=")
                    || tok.starts_with("abs=")
                    || tok.starts_with("abtn=")
                    || tok.starts_with("awheel=");
                if is_unsupported_tok {
                    return Err(format!("--input token {{{tok}}} is not supported by unkernel-native (N1)"));
                }
                // Match cli.mjs:716: only [\d.]+ tokens are pauses; any other
                // `{...}` (e.g. {1e3}, {-1}, {foo}) is literal text.
                if !tok.is_empty() && tok.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
                    let secs = tok
                        .parse::<f64>()
                        .ok()
                        .filter(|s| s.is_finite() && *s >= 0.0)
                        .ok_or_else(|| format!("--input: invalid pause {{{tok}}}"))?;
                    let pause = Duration::try_from_secs_f64(secs)
                        .map_err(|_| format!("--input: pause {{{tok}}} out of range"))?;
                    at = at
                        .checked_add(pause)
                        .ok_or_else(|| format!("--input: accumulated pause overflow at {{{tok}}}"))?;
                } else {
                    steps.push(ScheduledInput {
                        at,
                        bytes: format!("{{{tok}}}").into_bytes(),
                    });
                }
                cur = &rest[close + 1..];
            } else {
                steps.push(ScheduledInput {
                    at,
                    bytes: cur[open..].as_bytes().to_vec(),
                });
                break;
            }
        } else {
            steps.push(ScheduledInput {
                at,
                bytes: cur.as_bytes().to_vec(),
            });
            break;
        }
    }
    Ok(steps)
}

fn parse_args() -> Result<Option<CliOpts>, String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut distro = DistroArg::Default;
    let mut overlay = None;
    let mut initrd = InitrdArg::Bundled;
    let mut append = None;
    let mut mem_mib = 512u32;
    let mut size = None;
    let mut timeout = None;
    let mut input_raw: Option<String> = None;
    let mut input_delay = 0.0f64;

    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let next = |idx: &mut usize, name: &str| -> Result<String, String> {
            *idx += 1;
            args.get(*idx)
                .cloned()
                .ok_or_else(|| format!("{name} requires an argument"))
        };
        match a {
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(None);
            }
            "--distro" => {
                let v = next(&mut i, "--distro")?;
                distro = match v.as_str() {
                    "alpine" => DistroArg::Alpine,
                    "none" => DistroArg::None,
                    _ => DistroArg::File(PathBuf::from(v)),
                };
            }
            "--overlay" => {
                overlay = Some(PathBuf::from(next(&mut i, "--overlay")?));
            }
            "--initrd" => {
                let v = next(&mut i, "--initrd")?;
                initrd = if v == "none" {
                    InitrdArg::None
                } else {
                    InitrdArg::File(PathBuf::from(v))
                };
            }
            "--append" => {
                append = Some(next(&mut i, "--append")?);
            }
            "--mem" => {
                let v = next(&mut i, "--mem")?;
                mem_mib = v.parse().map_err(|_| format!("--mem: invalid MiB {v:?}"))?;
                if mem_mib == 0 {
                    return Err("--mem must be positive".into());
                }
            }
            "--size" => {
                let v = next(&mut i, "--size")?;
                size = Some(parse_size(&v)?);
            }
            "--timeout" => {
                let v = next(&mut i, "--timeout")?;
                let secs: f64 = v.parse().map_err(|_| format!("--timeout: invalid seconds {v:?}"))?;
                if !secs.is_finite() || secs <= 0.0 {
                    return Err("--timeout must be a positive number".into());
                }
                let d = Duration::try_from_secs_f64(secs)
                    .map_err(|_| format!("--timeout: duration {v:?} out of range"))?;
                timeout = Some(d);
            }
            "--input" => {
                input_raw = Some(next(&mut i, "--input")?);
            }
            "--input-delay" => {
                let v = next(&mut i, "--input-delay")?;
                input_delay = v
                    .parse()
                    .map_err(|_| format!("--input-delay: invalid seconds {v:?}"))?;
            }
            "--no-jit" | "--no-net" | "--no-vsock" => {}
            other => {
                return Err(format!("{other}: not supported by unkernel-native (N1)"));
            }
        }
        i += 1;
    }

    let input = match input_raw {
        Some(raw) => Some(parse_input_script(&raw, input_delay)?),
        None => None,
    };

    // Validate all timer deadlines against Instant::checked_add (including the
    // +2 s shutdown grace window for --timeout) so oversized finite values exit
    // 1 as usage errors rather than panicking after boot.
    let now = Instant::now();
    if let Some(d) = timeout {
        if now
            .checked_add(d)
            .and_then(|t| t.checked_add(Duration::from_secs(2)))
            .is_none()
        {
            return Err("--timeout: duration exceeds supported clock range".into());
        }
    }
    if let Some(ref steps) = input {
        for s in steps {
            if now.checked_add(s.at).is_none() {
                return Err("--input: accumulated pause exceeds supported clock range".into());
            }
        }
    }

    Ok(Some(CliOpts {
        distro,
        overlay,
        initrd,
        append,
        mem_mib,
        size,
        timeout,
        input,
    }))
}

fn find_alpine_erofs() -> Result<PathBuf, String> {
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            for cand in [dir.join("alpine.erofs"), dir.join("vendor/alpine.erofs")] {
                if cand.is_file() {
                    return Ok(cand);
                }
            }
        }
    }
    if let Ok(env_path) = env::var("UNKERNEL_NATIVE_DISTRO") {
        let p = PathBuf::from(&env_path);
        if p.is_file() {
            return Ok(p);
        }
        return Err(format!("UNKERNEL_NATIVE_DISTRO: no file {env_path}"));
    }
    let repo_vendor = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/alpine.erofs");
    if repo_vendor.is_file() {
        return Ok(repo_vendor);
    }
    let cwd_vendor = PathBuf::from("vendor/alpine.erofs");
    if cwd_vendor.is_file() {
        return Ok(cwd_vendor);
    }
    Err("alpine.erofs not found (run `mise run n1-fetch` or set UNKERNEL_NATIVE_DISTRO)".into())
}

struct DiagQueue {
    mu: Mutex<(VecDeque<String>, bool)>,
    cv: Condvar,
}

impl DiagQueue {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            mu: Mutex::new((VecDeque::new(), false)),
            cv: Condvar::new(),
        })
    }

    fn push(&self, line: String) {
        let mut g = self.mu.lock().unwrap();
        if !g.1 {
            g.0.push_back(line);
            self.cv.notify_one();
        }
    }

    fn finish(&self) {
        let mut g = self.mu.lock().unwrap();
        g.1 = true;
        self.cv.notify_one();
    }
}

fn poll_timeout_ms(until: Option<Instant>) -> c_int {
    match until {
        None => -1,
        Some(t) => {
            let now = Instant::now();
            if now >= t {
                0
            } else {
                let ms = (t - now).as_millis();
                if ms > c_int::MAX as u128 {
                    c_int::MAX
                } else {
                    ms as c_int
                }
            }
        }
    }
}

fn reason_label(r: &UnKernelResult) -> String {
    let msg = unsafe { CStr::from_ptr(r.message.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    if !msg.is_empty() {
        msg
    } else {
        match r.kind {
            UN_END_HALT => "halt".into(),
            UN_END_PANIC => "panic".into(),
            UN_END_TRAP => "trap".into(),
            UN_END_FATAL => "fatal".into(),
            UN_END_STOPPED => "stopped".into(),
            _ => "ended".into(),
        }
    }
}

fn exit_status_of(r: &UnKernelResult) -> i32 {
    match r.kind {
        UN_END_HALT => (r.exit_code & 0xff) as i32,
        UN_END_PANIC => 253,
        UN_END_TRAP => 254,
        UN_END_FATAL => 255,
        UN_END_STOPPED => 0,
        _ => 255,
    }
}

fn main() {
    // Ignore SIGPIPE from the start so a closed stdout/stderr yields EPIPE
    // instead of killing the process before restoring the terminal.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        libc::atexit(restore_terminal);
    }
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        prev_hook(info);
    }));

    let opts = match parse_args() {
        Ok(Some(o)) => o,
        Ok(None) => return,
        Err(e) => {
            eprintln!("[host] {e}");
            process::exit(1);
        }
    };

    // Resolve distro: with --initrd or --append there is no default distro (cli.mjs:54-55).
    let has_initrd_or_append = !matches!(opts.initrd, InitrdArg::Bundled) || opts.append.is_some();
    let distro_path: Option<PathBuf> = match &opts.distro {
        DistroArg::Default => {
            if has_initrd_or_append {
                None
            } else {
                match find_alpine_erofs() {
                    Ok(p) => Some(p),
                    Err(e) => {
                        eprintln!("[host] {e}");
                        process::exit(1);
                    }
                }
            }
        }
        DistroArg::Alpine => match find_alpine_erofs() {
            Ok(p) => Some(p),
            Err(e) => {
                eprintln!("[host] {e}");
                process::exit(1);
            }
        },
        DistroArg::None => None,
        DistroArg::File(p) => {
            if !p.exists() {
                eprintln!("[host] --distro: no file {}", p.display());
                process::exit(1);
            }
            Some(p.clone())
        }
    };

    let overlay_path = opts.overlay.clone();
    if let Some(ref p) = overlay_path {
        if !p.exists() {
            eprintln!("[host] --overlay: no file {}", p.display());
            process::exit(1);
        }
    }

    let custom_initrd: Option<Vec<u8>> = match &opts.initrd {
        InitrdArg::Bundled | InitrdArg::None => None,
        InitrdArg::File(p) => match fs::read(p) {
            Ok(bytes) => Some(bytes),
            Err(e) => {
                eprintln!("[host] --initrd {}: {e}", p.display());
                process::exit(1);
            }
        },
    };

    // Compute cmdline explicitly, matching cli.mjs:360-368, 645-648.
    let explicit_cmdline: Option<CString> = if let Some(ref a) = opts.append {
        Some(CString::new(a.as_str()).unwrap_or_else(|_| {
            eprintln!("[host] --append contains NUL byte");
            process::exit(1);
        }))
    } else if matches!(opts.initrd, InitrdArg::Bundled) {
        None // use bundled cmdline from un_boot_resolve
    } else if matches!(opts.initrd, InitrdArg::None) && (distro_path.is_some() || overlay_path.is_some()) {
        let s = if distro_path.is_some() {
            "console=hvc0 root=/dev/wda ro"
        } else {
            "console=hvc0 root=/dev/wda rw"
        };
        Some(CString::new(s).unwrap())
    } else {
        Some(CString::new("console=hvc0 rdinit=/init").unwrap())
    };

    let distro_c = distro_path.as_ref().map(|p| {
        CString::new(p.to_str().unwrap_or("")).unwrap_or_else(|_| {
            eprintln!("[host] invalid --distro path");
            process::exit(1);
        })
    });
    let overlay_c = overlay_path.as_ref().map(|p| {
        CString::new(p.to_str().unwrap_or("")).unwrap_or_else(|_| {
            eprintln!("[host] invalid --overlay path");
            process::exit(1);
        })
    });

    let has_disks = if distro_c.is_some() || overlay_c.is_some() { 1 } else { 0 };
    let boot_ov = UnBootOverrides {
        initrd_mode: match &opts.initrd {
            InitrdArg::Bundled => UN_INITRD_BUNDLED,
            InitrdArg::None => UN_INITRD_NONE,
            InitrdArg::File(_) => UN_INITRD_CUSTOM,
        },
        initrd_data: match &opts.initrd {
            InitrdArg::Bundled | InitrdArg::None => ptr::null(),
            InitrdArg::File(_) => custom_initrd.as_ref().unwrap().as_ptr(),
        },
        initrd_len: custom_initrd.as_ref().map_or(0, Vec::len),
        cmdline: explicit_cmdline.as_ref().map_or(ptr::null(), |c| c.as_ptr()),
        has_disks,
    };

    let (init_cols, init_rows) = opts
        .size
        .or_else(query_stdout_winsize)
        .unwrap_or((80, 24));
    let follow_winsize = opts.size.is_none() && unsafe { libc::isatty(libc::STDOUT_FILENO) } == 1;

    let (sig_rd, sig_wr) = make_pipe(true, true).unwrap_or_else(|e| {
        eprintln!("[host] {e}");
        process::exit(1);
    });
    let (end_rd, end_wr) = make_pipe(true, true).unwrap_or_else(|e| {
        eprintln!("[host] {e}");
        process::exit(1);
    });
    let (out_done_rd, out_done_wr) = make_pipe(true, true).unwrap_or_else(|e| {
        eprintln!("[host] {e}");
        process::exit(1);
    });
    let (diag_done_rd, diag_done_wr) = make_pipe(true, true).unwrap_or_else(|e| {
        eprintln!("[host] {e}");
        process::exit(1);
    });

    SIG_PIPE_WR.store(sig_wr, Ordering::SeqCst);
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = on_signal as *const () as usize;
        libc::sigemptyset(&mut sa.sa_mask);
        sa.sa_flags = 0;
        libc::sigaction(libc::SIGINT, &sa, ptr::null_mut());
        libc::sigaction(libc::SIGTERM, &sa, ptr::null_mut());
        libc::sigaction(libc::SIGHUP, &sa, ptr::null_mut());
        if follow_winsize {
            libc::sigaction(libc::SIGWINCH, &sa, ptr::null_mut());
        }
    }

    let app_cfg = UnAppConfig {
        kernel: UnKernelConfig {
            memory_mib: opts.mem_mib,
            distro_path: distro_c.as_ref().map_or(ptr::null(), |c| c.as_ptr()),
            overlay_path: overlay_c.as_ref().map_or(ptr::null(), |c| c.as_ptr()),
            boot: &boot_ov,
            stack_size: 0,
            headroom: 0,
            cols: init_cols,
            rows: init_rows,
        },
        jit: 0,
        on_end: Some(on_app_end),
        on_end_ctx: end_wr as isize as *mut c_void,
    };

    let mut err_buf = [0 as c_char; 512];
    let app = unsafe { un_app_boot(&app_cfg, err_buf.as_mut_ptr(), err_buf.len()) };
    if app.is_null() {
        let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }.to_string_lossy();
        eprintln!("[host] boot failed: {msg}");
        process::exit(1);
    }

    // Mode selection (cli.mjs:587): scripted beats TTY; else interactive if stdin is a TTY; else piped.
    let scripted = opts.input.is_some();
    let stdin_is_tty = unsafe { libc::isatty(libc::STDIN_FILENO) } == 1;
    let interactive = !scripted && stdin_is_tty;
    let mut watch_stdin = !scripted;

    if interactive {
        unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(libc::STDIN_FILENO, &mut t) == 0 {
                SAVED_TERMIOS = t;
                TERMIOS_SAVED.store(true, Ordering::SeqCst);
                libc::cfmakeraw(&mut t);
                let _ = libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &t);
            }
        }
    }

    // Diagnostics thread: writes queued `[host] ...` lines to stderr (fd 2),
    // then writes 1 byte to diag_done_wr so the controller can poll completion.
    let diag_q = DiagQueue::new();
    let diag_q_thread = Arc::clone(&diag_q);
    let diag_thread = thread::spawn(move || {
        let mut stderr_closed = false;
        loop {
            let item = {
                let mut g = diag_q_thread.mu.lock().unwrap();
                while g.0.is_empty() && !g.1 {
                    g = diag_q_thread.cv.wait(g).unwrap();
                }
                if let Some(line) = g.0.pop_front() {
                    Some(line)
                } else {
                    None
                }
            };
            match item {
                Some(line) => {
                    if !stderr_closed {
                        if let Err(e) = write_all_fd(libc::STDERR_FILENO, line.as_bytes()) {
                            if e == libc::EPIPE {
                                stderr_closed = true;
                            }
                        }
                    }
                }
                None => break,
            }
        }
        let b: u8 = b'F';
        unsafe {
            let _ = libc::write(diag_done_wr, (&b as *const u8).cast::<c_void>(), 1);
            libc::close(diag_done_wr);
        }
    });

    // Output thread: reads console events from un_app_read(-1) and writes to stdout.
    let app_addr = app as usize;
    let out_thread = thread::spawn(move || {
        let app_ptr = app_addr as *mut UnApp;
        let mut buf = [0u8; 65536];
        let mut ev: UnAppEvent = unsafe { std::mem::zeroed() };
        let mut stdout_closed = false;
        loop {
            let rc = unsafe { un_app_read(app_ptr, buf.as_mut_ptr(), buf.len(), -1, &mut ev) };
            if rc != UN_APP_OK {
                break;
            }
            match ev.type_ {
                UN_APP_EV_CONSOLE => {
                    if !stdout_closed && ev.len > 0 {
                        if let Err(e) = write_all_fd(libc::STDOUT_FILENO, &buf[..ev.len]) {
                            if e == libc::EPIPE {
                                stdout_closed = true;
                            }
                        }
                    }
                }
                UN_APP_EV_EXIT => break,
                _ => {}
            }
        }
        let b: u8 = b'D';
        unsafe {
            let _ = libc::write(out_done_wr, (&b as *const u8).cast::<c_void>(), 1);
            libc::close(out_done_wr);
        }
    });

    let boot_start = Instant::now();
    let timeout_at = match opts.timeout {
        Some(d) => match boot_start
            .checked_add(d)
            .and_then(|t| t.checked_add(Duration::from_secs(2)).map(|_| t))
        {
            Some(t) => Some(t),
            None => {
                eprintln!("[host] --timeout: duration exceeds supported clock range");
                unsafe { un_app_free(app) };
                process::exit(1);
            }
        },
        None => None,
    };
    let mut script_steps: VecDeque<(Instant, Vec<u8>)> = VecDeque::new();
    for step in opts.input.unwrap_or_default() {
        match boot_start.checked_add(step.at) {
            Some(at) => script_steps.push_back((at, step.bytes)),
            None => {
                eprintln!("[host] --input: accumulated pause exceeds supported clock range");
                unsafe { un_app_free(app) };
                process::exit(1);
            }
        }
    }

    // Controller main loop: decides the single end event and latches status.
    enum EndWin {
        Natural,
        Timeout,
        Quit,
    }

    let mut guest_ended = false;
    let mut out_drained = false;

    let (win, latched_status, deadline, final_line_override) = loop {
        let now = Instant::now();
        // Dispatch any due scripted input steps.
        while let Some((step_at, _)) = script_steps.front() {
            if now >= *step_at {
                let (_, bytes) = script_steps.pop_front().unwrap();
                if !bytes.is_empty() {
                    unsafe {
                        let _ = un_app_write(app, bytes.as_ptr(), bytes.len());
                    }
                }
            } else {
                break;
            }
        }

        if let Some(t_at) = timeout_at {
            if now >= t_at {
                break (
                    EndWin::Timeout,
                    124,
                    t_at + Duration::from_secs(2),
                    Some("[host] kernel exited: timeout (code 124)\n".to_string()),
                );
            }
        }

        let mut next_wake = timeout_at;
        if let Some((step_at, _)) = script_steps.front() {
            next_wake = Some(match next_wake {
                Some(t) => t.min(*step_at),
                None => *step_at,
            });
        }

        let mut pfds = [
            libc::pollfd { fd: sig_rd, events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: end_rd, events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: out_done_rd, events: libc::POLLIN, revents: 0 },
            libc::pollfd {
                fd: if watch_stdin { libc::STDIN_FILENO } else { -1 },
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let nfds = if watch_stdin { 4 } else { 3 };
        let tmo = poll_timeout_ms(next_wake);
        let prc = unsafe { libc::poll(pfds.as_mut_ptr(), nfds, tmo) };
        if prc < 0 {
            let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            if err == libc::EINTR {
                continue;
            }
        }

        if (pfds[0].revents & libc::POLLIN) != 0 {
            let mut sb = [0u8; 64];
            let n = drain_pipe_nonblock(sig_rd, &mut sb);
            let mut quit = false;
            let mut winch = false;
            for &b in &sb[..n] {
                if b == b'Q' {
                    quit = true;
                } else if b == b'W' {
                    winch = true;
                }
            }
            if quit {
                let d = Instant::now() + Duration::from_secs(2);
                break (
                    EndWin::Quit,
                    0,
                    d,
                    Some("[host] kernel exited: user quit (code 0)\n".to_string()),
                );
            }
            if winch && follow_winsize {
                if let Some((c, r)) = query_stdout_winsize() {
                    unsafe {
                        let _ = un_app_resize(app, c, r);
                    }
                }
            }
        }

        if (pfds[2].revents & libc::POLLIN) != 0 {
            let mut b = [0u8; 16];
            let _ = drain_pipe_nonblock(out_done_rd, &mut b);
            out_drained = true;
        }

        if (pfds[1].revents & libc::POLLIN) != 0 {
            let mut b = [0u8; 16];
            let _ = drain_pipe_nonblock(end_rd, &mut b);
            guest_ended = true;
            let mut res: UnKernelResult = unsafe { std::mem::zeroed() };
            unsafe {
                let _ = un_app_ended(app, &mut res);
            }
            let st = exit_status_of(&res);
            let d = Instant::now() + Duration::from_secs(2);
            break (EndWin::Natural, st, d, None);
        }

        if watch_stdin && (pfds[3].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0 {
            let mut ib = [0u8; 4096];
            let n = unsafe { libc::read(libc::STDIN_FILENO, ib.as_mut_ptr().cast::<c_void>(), ib.len()) };
            if n > 0 {
                let slice = &ib[..n as usize];
                if interactive && slice.contains(&29u8) {
                    diag_q.push("\n[host] Ctrl-] pressed, exiting\n".to_string());
                    let d = Instant::now() + Duration::from_secs(2);
                    break (
                        EndWin::Quit,
                        0,
                        d,
                        Some("[host] kernel exited: user quit (code 0)\n".to_string()),
                    );
                }
                unsafe {
                    let _ = un_app_write(app, slice.as_ptr(), slice.len());
                }
            } else if n == 0 {
                // EOF on piped stdin stops reading and does not end the run (cli.mjs).
                watch_stdin = false;
            } else {
                let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
                if err != libc::EINTR && err != libc::EAGAIN {
                    watch_stdin = false;
                }
            }
        }
    };

    // Shutdown sequence sharing the single absolute deadline D.
    if !matches!(win, EndWin::Natural) {
        unsafe { un_app_stop(app) };
    }

    // Wait for guest end (end_rd) and output drain (out_done_rd) until D.
    while (!guest_ended || !out_drained) && Instant::now() < deadline {
        let mut pfds = [
            libc::pollfd {
                fd: if guest_ended { -1 } else { end_rd },
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: if out_drained { -1 } else { out_done_rd },
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let tmo = poll_timeout_ms(Some(deadline));
        let prc = unsafe { libc::poll(pfds.as_mut_ptr(), 2, tmo) };
        if prc < 0 {
            let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            if err == libc::EINTR {
                continue;
            }
        }
        if !guest_ended && (pfds[0].revents & libc::POLLIN) != 0 {
            let mut b = [0u8; 16];
            let _ = drain_pipe_nonblock(end_rd, &mut b);
            guest_ended = true;
        }
        if !out_drained && (pfds[1].revents & libc::POLLIN) != 0 {
            let mut b = [0u8; 16];
            let _ = drain_pipe_nonblock(out_done_rd, &mut b);
            out_drained = true;
        }
        if !guest_ended && unsafe { un_app_ended(app, ptr::null_mut()) } != 0 {
            guest_ended = true;
        }
    }

    // Queue final diagnostic line and finish diagnostics queue.
    let final_line = if let Some(line) = final_line_override {
        line
    } else {
        let mut res: UnKernelResult = unsafe { std::mem::zeroed() };
        let ended = unsafe { un_app_ended(app, &mut res) } != 0;
        if ended {
            let reason = reason_label(&res);
            let raw_code = match res.kind {
                UN_END_HALT => res.exit_code,
                UN_END_PANIC => 253,
                UN_END_TRAP => 254,
                UN_END_FATAL => 255,
                UN_END_STOPPED => 0,
                _ => 255,
            };
            format!("[host] kernel exited: {reason} (code {raw_code})\n")
        } else {
            format!("[host] kernel exited: ended (code {latched_status})\n")
        }
    };
    diag_q.push(final_line);
    diag_q.finish();

    // Poll diag_done_rd until D before joining diagnostics thread.
    let mut diag_done = false;
    while !diag_done && Instant::now() < deadline {
        let mut pfd = libc::pollfd {
            fd: diag_done_rd,
            events: libc::POLLIN,
            revents: 0,
        };
        let tmo = poll_timeout_ms(Some(deadline));
        let prc = unsafe { libc::poll(&mut pfd, 1, tmo) };
        if prc < 0 {
            let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            if err == libc::EINTR {
                continue;
            }
        }
        if (pfd.revents & (libc::POLLIN | libc::POLLHUP)) != 0 {
            let mut b = [0u8; 16];
            let _ = drain_pipe_nonblock(diag_done_rd, &mut b);
            diag_done = true;
        }
    }

    // Always restore terminal before exit / _exit.
    restore_terminal();

    if guest_ended && out_drained && diag_done {
        let _ = out_thread.join();
        let _ = diag_thread.join();
        unsafe {
            un_app_free(app);
            libc::close(end_wr);
            libc::close(end_rd);
            libc::close(out_done_rd);
            libc::close(diag_done_rd);
            SIG_PIPE_WR.store(-1, Ordering::SeqCst);
            libc::close(sig_wr);
            libc::close(sig_rd);
        }
        process::exit(latched_status);
    } else {
        // Hard deadline D reached (guest unstopped, stdout stalled, or stderr stalled):
        // do NO blocking I/O and do NOT call un_app_free; _exit immediately.
        unsafe { libc::_exit(latched_status) };
    }
}
