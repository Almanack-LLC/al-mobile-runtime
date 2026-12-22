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

       unkernel-native [boot-opts] run [--user NAME] [--cwd DIR]
       [--env KEY=VAL]... -- CMD [ARGS...]

Interactive when stdin is a TTY (raw mode; Ctrl-] quits).
`run -- CMD` runs CMD in pipes mode over vsock (stdout/stderr separated).
Exit codes: guest halt/command code, 124 --timeout, 253 panic, 254 trap, 255 fatal.";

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
        let b: u8 = match sig {
            libc::SIGWINCH => b'W',
            libc::SIGINT => b'I',
            libc::SIGTERM => b'T',
            _ => b'H',
        };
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

struct RunSpec {
    cmd: Vec<String>,
    user: Option<String>,
    cwd: Option<String>,
    env: Vec<String>,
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
    no_vsock: bool,
    run: Option<RunSpec>,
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
    let mut no_vsock = false;
    let mut is_run = false;
    let mut run_user: Option<String> = None;
    let mut run_cwd: Option<String> = None;
    let mut run_env: Vec<String> = Vec::new();
    let mut run_cmd: Vec<String> = Vec::new();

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
            "run" if !is_run => {
                is_run = true;
            }
            "--" if is_run => {
                run_cmd.extend_from_slice(&args[i + 1..]);
                break;
            }
            "--user" if is_run => {
                run_user = Some(next(&mut i, "--user")?);
            }
            "--cwd" if is_run => {
                run_cwd = Some(next(&mut i, "--cwd")?);
            }
            "--env" if is_run => {
                run_env.push(next(&mut i, "--env")?);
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
            "--no-vsock" => {
                no_vsock = true;
            }
            "--no-jit" | "--no-net" => {}
            other => {
                return Err(format!("{other}: not supported by unkernel-native (N1)"));
            }
        }
        i += 1;
    }

    let run = if is_run {
        if no_vsock {
            return Err("run: cannot combine `run` with --no-vsock".into());
        }
        if input_raw.is_some() {
            return Err("run: --input is not supported with `run`".into());
        }
        if run_cmd.is_empty() {
            return Err("run: expected `-- CMD [ARGS...]`".into());
        }
        Some(RunSpec {
            cmd: run_cmd,
            user: run_user,
            cwd: run_cwd,
            env: run_env,
        })
    } else {
        None
    };

    let input = match input_raw {
        Some(raw) => Some(parse_input_script(&raw, input_delay)?),
        None => None,
    };

    Ok(Some(CliOpts {
        distro,
        overlay,
        initrd,
        append,
        mem_mib,
        size,
        timeout,
        input,
        no_vsock,
        run,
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

    // Compute all absolute timer deadlines BEFORE un_app_boot and before any
    // thread is spawned, so an out-of-range duration exits 1 with no app or
    // reader thread to tear down.
    let boot_start = Instant::now();
    let timeout_at = match opts.timeout {
        Some(d) => match boot_start
            .checked_add(d)
            .and_then(|t| t.checked_add(Duration::from_secs(2)).map(|_| t))
        {
            Some(t) => Some(t),
            None => {
                eprintln!("[host] --timeout: duration exceeds supported clock range");
                process::exit(1);
            }
        },
        None => None,
    };
    let scripted = opts.input.is_some();
    let mut script_steps: VecDeque<(Instant, Vec<u8>)> = VecDeque::new();
    for step in opts.input.unwrap_or_default() {
        match boot_start.checked_add(step.at) {
            Some(at) => script_steps.push_back((at, step.bytes)),
            None => {
                eprintln!("[host] --input: accumulated pause exceeds supported clock range");
                process::exit(1);
            }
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
            no_vsock: if opts.no_vsock { 1 } else { 0 },
        },
        jit: 0,
        on_end: Some(on_app_end),
        on_end_ctx: end_wr as isize as *mut c_void,
        on_diag: None,
        on_diag_ctx: ptr::null_mut(),
    };

    let mut err_buf = [0 as c_char; 512];
    let app = unsafe { un_app_boot(&app_cfg, err_buf.as_mut_ptr(), err_buf.len()) };
    if app.is_null() {
        let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }.to_string_lossy();
        eprintln!("[host] boot failed: {msg}");
        process::exit(1);
    }

    if let Some(run_spec) = opts.run {
        run_command_mode(app, run_spec, timeout_at, sig_rd, sig_wr, end_rd, end_wr);
    }

    // Mode selection (cli.mjs:587): scripted beats TTY; else interactive if stdin is a TTY; else piped.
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
                if b == b'I' || b == b'T' || b == b'H' {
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

const CLI_OUT_QUEUE_CAP: usize = 256 * 1024;

struct ByteQueueInner {
    chunks: VecDeque<Vec<u8>>,
    bytes: usize,
    closed: bool,
    aborted: bool,
}

struct ByteQueue {
    mu: Mutex<ByteQueueInner>,
    cv: Condvar,
}

impl ByteQueue {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            mu: Mutex::new(ByteQueueInner {
                chunks: VecDeque::new(),
                bytes: 0,
                closed: false,
                aborted: false,
            }),
            cv: Condvar::new(),
        })
    }

    /// Lossless backpressure: blocks when queued bytes exceed CLI_OUT_QUEUE_CAP
    /// unless aborted (forced shutdown).
    fn push(&self, chunk: Vec<u8>) -> bool {
        if chunk.is_empty() {
            return true;
        }
        let mut g = self.mu.lock().unwrap();
        while !g.aborted && g.bytes > 0 && g.bytes.saturating_add(chunk.len()) > CLI_OUT_QUEUE_CAP {
            g = self.cv.wait(g).unwrap();
        }
        if g.aborted || g.closed {
            return false;
        }
        g.bytes += chunk.len();
        g.chunks.push_back(chunk);
        self.cv.notify_all();
        true
    }

    fn pop(&self) -> Option<Vec<u8>> {
        let mut g = self.mu.lock().unwrap();
        loop {
            if g.aborted {
                return None;
            }
            if let Some(chunk) = g.chunks.pop_front() {
                g.bytes -= chunk.len();
                self.cv.notify_all();
                return Some(chunk);
            }
            if g.closed {
                return None;
            }
            g = self.cv.wait(g).unwrap();
        }
    }

    /// Normal end: preserve all queued chunks for the writer thread to drain.
    fn finish(&self) {
        let mut g = self.mu.lock().unwrap();
        g.closed = true;
        self.cv.notify_all();
    }

    /// Forced shutdown: immediately unblock producer and writer.
    fn abort(&self) {
        let mut g = self.mu.lock().unwrap();
        g.aborted = true;
        g.chunks.clear();
        g.bytes = 0;
        self.cv.notify_all();
    }
}

fn spawn_fd_writer(q: Arc<ByteQueue>, fd: c_int, done_wr: c_int) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut pipe_closed = false;
        while let Some(chunk) = q.pop() {
            if !pipe_closed {
                if let Err(e) = write_all_fd(fd, &chunk) {
                    if e == libc::EPIPE {
                        pipe_closed = true;
                    }
                }
            }
        }
        let b: u8 = b'D';
        unsafe {
            let _ = libc::write(done_wr, (&b as *const u8).cast::<c_void>(), 1);
            libc::close(done_wr);
        }
    })
}

fn run_command_mode(
    app: *mut UnApp,
    spec: RunSpec,
    timeout_at: Option<Instant>,
    sig_rd: c_int,
    sig_wr: c_int,
    end_rd: c_int,
    end_wr: c_int,
) -> ! {
    // Drain console in the background so the guest console buffer never stalls,
    // keeping host stdout/stderr clean for CMD.
    let (console_done_rd, console_done_wr) = make_pipe(true, true).unwrap_or_else(|e| {
        eprintln!("[host] {e}");
        unsafe { un_app_free(app) };
        process::exit(1);
    });
    let app_addr = app as usize;
    let console_thread = thread::spawn(move || {
        let app_ptr = app_addr as *mut UnApp;
        let mut buf = [0u8; 16384];
        let mut ev: UnAppEvent = unsafe { std::mem::zeroed() };
        loop {
            let rc = unsafe { un_app_read(app_ptr, buf.as_mut_ptr(), buf.len(), -1, &mut ev) };
            if rc != UN_APP_OK || ev.type_ == UN_APP_EV_EXIT {
                break;
            }
        }
        let b: u8 = b'C';
        unsafe {
            let _ = libc::write(console_done_wr, (&b as *const u8).cast::<c_void>(), 1);
            libc::close(console_done_wr);
        }
    });

    // Build C strings for un_app_spawn.
    let to_cstr = |s: &str, label: &str| -> CString {
        CString::new(s).unwrap_or_else(|_| {
            eprintln!("[host] {label} contains NUL byte");
            unsafe { un_app_stop(app) };
            unsafe { libc::_exit(1) };
        })
    };
    let file_c = to_cstr(&spec.cmd[0], "command");
    let args_c: Vec<CString> = spec.cmd[1..].iter().map(|s| to_cstr(s, "arg")).collect();
    let args_ptrs: Vec<*const c_char> = args_c.iter().map(|c| c.as_ptr()).collect();
    let env_c: Vec<CString> = spec.env.iter().map(|s| to_cstr(s, "--env")).collect();
    let env_ptrs: Vec<*const c_char> = env_c.iter().map(|c| c.as_ptr()).collect();
    let cwd_c = spec.cwd.as_deref().map(|s| to_cstr(s, "--cwd"));
    let user_c = spec.user.as_deref().map(|s| to_cstr(s, "--user"));

    let spawn_tmo_ms: c_int = match timeout_at {
        Some(t) => {
            let now = Instant::now();
            if now >= t {
                eprintln!("[host] timed out before spawning command");
                unsafe { un_app_stop(app) };
                unsafe { libc::_exit(124) };
            }
            let ms = (t - now).as_millis();
            ms.clamp(1, c_int::MAX as u128) as c_int
        }
        None => 30_000,
    };

    let scfg = UnAppSpawnConfig {
        file: file_c.as_ptr(),
        args: if args_ptrs.is_empty() { ptr::null() } else { args_ptrs.as_ptr() },
        argc: args_ptrs.len(),
        env: if env_ptrs.is_empty() { ptr::null() } else { env_ptrs.as_ptr() },
        envc: env_ptrs.len(),
        cwd: cwd_c.as_ref().map_or(ptr::null(), |c| c.as_ptr()),
        user: user_c.as_ref().map_or(ptr::null(), |c| c.as_ptr()),
        term: ptr::null(),
        mode: UN_SPAWN_PIPES,
        cols: 0,
        rows: 0,
        timeout_ms: spawn_tmo_ms,
    };

    let mut spawn_rc: c_int = 0;
    let mut err_buf = [0 as c_char; 512];
    let proc_ptr = unsafe { un_app_spawn(app, &scfg, &mut spawn_rc, err_buf.as_mut_ptr(), err_buf.len()) };
    if proc_ptr.is_null() {
        let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }.to_string_lossy();
        let code = if spawn_rc == UN_APP_ETIMEDOUT && timeout_at.is_some() {
            124
        } else {
            eprintln!("[host] spawn failed: {msg}");
            1
        };
        unsafe { un_app_stop(app) };
        let dl = Instant::now() + Duration::from_secs(2);
        let mut guest_ended = false;
        let mut console_done = false;
        while (!guest_ended || !console_done) && Instant::now() < dl {
            let mut pfds = [
                libc::pollfd { fd: if guest_ended { -1 } else { end_rd }, events: libc::POLLIN, revents: 0 },
                libc::pollfd { fd: if console_done { -1 } else { console_done_rd }, events: libc::POLLIN, revents: 0 },
            ];
            let _ = unsafe { libc::poll(pfds.as_mut_ptr(), 2, poll_timeout_ms(Some(dl))) };
            if !guest_ended && (pfds[0].revents & libc::POLLIN) != 0 {
                let mut b = [0u8; 16];
                let _ = drain_pipe_nonblock(end_rd, &mut b);
                guest_ended = true;
            }
            if !console_done && (pfds[1].revents & libc::POLLIN) != 0 {
                let mut b = [0u8; 16];
                let _ = drain_pipe_nonblock(console_done_rd, &mut b);
                console_done = true;
            }
            if !guest_ended && unsafe { un_app_ended(app, ptr::null_mut()) } != 0 {
                guest_ended = true;
            }
        }
        if guest_ended && console_done {
            let _ = console_thread.join();
            unsafe { un_app_free(app) };
            process::exit(code);
        }
        unsafe { libc::_exit(code) };
    }

    let (proc_done_rd, proc_done_wr) = make_pipe(true, true).unwrap();
    let (stdin_stop_rd, stdin_stop_wr) = make_pipe(true, true).unwrap();
    let (stdin_done_rd, stdin_done_wr) = make_pipe(true, true).unwrap();
    let (stdout_done_rd, stdout_done_wr) = make_pipe(true, true).unwrap();
    let (stderr_done_rd, stderr_done_wr) = make_pipe(true, true).unwrap();

    let stdout_q = ByteQueue::new();
    let stderr_q = ByteQueue::new();
    let stdout_thread = spawn_fd_writer(Arc::clone(&stdout_q), libc::STDOUT_FILENO, stdout_done_wr);
    let stderr_thread = spawn_fd_writer(Arc::clone(&stderr_q), libc::STDERR_FILENO, stderr_done_wr);

    let proc_status = Arc::new(AtomicI32::new(255));
    let proc_status_t = Arc::clone(&proc_status);
    let stdout_q_t = Arc::clone(&stdout_q);
    let stderr_q_t = Arc::clone(&stderr_q);
    let proc_addr = proc_ptr as usize;
    let proc_out_thread = thread::spawn(move || {
        let p = proc_addr as *mut UnAppProc;
        let mut buf = [0u8; 16384];
        let mut ev: UnAppProcEvent = unsafe { std::mem::zeroed() };
        loop {
            let rc = unsafe { un_app_proc_read(p, buf.as_mut_ptr(), buf.len(), -1, &mut ev) };
            if rc != UN_APP_OK {
                proc_status_t.store(255, Ordering::SeqCst);
                break;
            }
            match ev.type_ {
                UN_PROC_EV_STDOUT => {
                    if ev.len > 0 && !stdout_q_t.push(buf[..ev.len].to_vec()) {
                        break;
                    }
                }
                UN_PROC_EV_STDERR => {
                    if ev.len > 0 && !stderr_q_t.push(buf[..ev.len].to_vec()) {
                        break;
                    }
                }
                UN_PROC_EV_EXIT => {
                    proc_status_t.store(ev.status, Ordering::SeqCst);
                    break;
                }
                _ => {}
            }
        }
        // Normal EXIT preserves all queued output for stdout_thread / stderr_thread.
        stdout_q_t.finish();
        stderr_q_t.finish();
        let b: u8 = b'P';
        unsafe {
            let _ = libc::write(proc_done_wr, (&b as *const u8).cast::<c_void>(), 1);
            libc::close(proc_done_wr);
        }
    });

    let stdin_thread = thread::spawn(move || {
        let p = proc_addr as *mut UnAppProc;
        let mut ib = [0u8; 4096];
        loop {
            let mut pfds = [
                libc::pollfd { fd: stdin_stop_rd, events: libc::POLLIN, revents: 0 },
                libc::pollfd { fd: libc::STDIN_FILENO, events: libc::POLLIN, revents: 0 },
            ];
            let prc = unsafe { libc::poll(pfds.as_mut_ptr(), 2, -1) };
            if prc < 0 {
                let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
                if err == libc::EINTR {
                    continue;
                }
                break;
            }
            if (pfds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0 {
                break;
            }
            if (pfds[1].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)) != 0 {
                let n = unsafe { libc::read(libc::STDIN_FILENO, ib.as_mut_ptr().cast::<c_void>(), ib.len()) };
                if n > 0 {
                    let mut written = 0usize;
                    let wrc = unsafe {
                        un_app_proc_write(p, ib.as_ptr(), n as usize, -1, &mut written)
                    };
                    if wrc != UN_APP_OK {
                        break;
                    }
                } else if n == 0 {
                    let _ = unsafe { un_app_proc_close_stdin(p) };
                    break;
                } else {
                    let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
                    if err == libc::EINTR || err == libc::EAGAIN {
                        continue;
                    }
                    break;
                }
            }
        }
        let b: u8 = b'I';
        unsafe {
            let _ = libc::write(stdin_done_wr, (&b as *const u8).cast::<c_void>(), 1);
            libc::close(stdin_done_wr);
        }
    });

    enum RunWin {
        ProcExit,
        Timeout,
        Signal,
        GuestEnded,
    }

    let mut guest_ended = false;
    let mut proc_done = false;
    let mut sig_forwarded = false;

    let (win, latched_status, deadline) = loop {
        if let Some(t_at) = timeout_at {
            if Instant::now() >= t_at {
                // Controller NEVER blocks: cancel proc first (non-blocking).
                unsafe { un_app_proc_cancel(proc_ptr) };
                break (RunWin::Timeout, 124, t_at + Duration::from_secs(2));
            }
        }

        let mut pfds = [
            libc::pollfd { fd: sig_rd, events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: end_rd, events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: proc_done_rd, events: libc::POLLIN, revents: 0 },
        ];
        let prc = unsafe { libc::poll(pfds.as_mut_ptr(), 3, poll_timeout_ms(timeout_at)) };
        if prc < 0 {
            let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            if err == libc::EINTR {
                continue;
            }
        }

        if (pfds[2].revents & libc::POLLIN) != 0 {
            let mut b = [0u8; 16];
            let _ = drain_pipe_nonblock(proc_done_rd, &mut b);
            proc_done = true;
            let st = proc_status.load(Ordering::SeqCst);
            break (RunWin::ProcExit, st, Instant::now() + Duration::from_secs(2));
        }

        if (pfds[0].revents & libc::POLLIN) != 0 {
            let mut sb = [0u8; 64];
            let n = drain_pipe_nonblock(sig_rd, &mut sb);
            let mut force_quit_status: Option<i32> = None;
            for &b in &sb[..n] {
                if b == b'H' {
                    force_quit_status = Some(128 + libc::SIGHUP);
                } else if b == b'I' || b == b'T' {
                    if sig_forwarded {
                        let sig = if b == b'I' { libc::SIGINT } else { libc::SIGTERM };
                        force_quit_status = Some(128 + sig);
                    } else {
                        sig_forwarded = true;
                        let sig_name: &[u8] = if b == b'I' { b"INT\0" } else { b"TERM\0" };
                        unsafe {
                            let _ = un_app_proc_kill(proc_ptr, sig_name.as_ptr().cast::<c_char>(), 0);
                        }
                    }
                }
            }
            if let Some(st) = force_quit_status {
                unsafe { un_app_proc_cancel(proc_ptr) };
                break (RunWin::Signal, st, Instant::now() + Duration::from_secs(2));
            }
        }

        if (pfds[1].revents & libc::POLLIN) != 0 {
            let mut b = [0u8; 16];
            let _ = drain_pipe_nonblock(end_rd, &mut b);
            guest_ended = true;
            break (RunWin::GuestEnded, 255, Instant::now() + Duration::from_secs(2));
        }
    };

    // Abort output queues ONLY on Timeout/Signal; on ProcExit and GuestEnded
    // preserve already-queued stdout/stderr and let the writers drain until D.
    let forced = matches!(win, RunWin::Timeout | RunWin::Signal);
    if forced {
        stdout_q.abort();
        stderr_q.abort();
    }

    // Always stop stdin_thread and cancel proc (even on normal EXIT, in case
    // stdin_thread is blocked in un_app_proc_write on peer credit).
    unsafe {
        let b: u8 = b'S';
        let _ = libc::write(stdin_stop_wr, (&b as *const u8).cast::<c_void>(), 1);
        un_app_proc_cancel(proc_ptr);
    }

    // Step 1: wait for stdin_thread and proc_out_thread before un_app_proc_free.
    let mut stdin_done = false;
    while (!stdin_done || !proc_done) && Instant::now() < deadline {
        let mut pfds = [
            libc::pollfd { fd: if stdin_done { -1 } else { stdin_done_rd }, events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: if proc_done { -1 } else { proc_done_rd }, events: libc::POLLIN, revents: 0 },
        ];
        let prc = unsafe { libc::poll(pfds.as_mut_ptr(), 2, poll_timeout_ms(Some(deadline))) };
        if prc < 0 {
            let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            if err == libc::EINTR {
                continue;
            }
        }
        if !stdin_done && (pfds[0].revents & libc::POLLIN) != 0 {
            let mut b = [0u8; 16];
            let _ = drain_pipe_nonblock(stdin_done_rd, &mut b);
            stdin_done = true;
        }
        if !proc_done && (pfds[1].revents & libc::POLLIN) != 0 {
            let mut b = [0u8; 16];
            let _ = drain_pipe_nonblock(proc_done_rd, &mut b);
            proc_done = true;
        }
    }

    if stdin_done && proc_done {
        let _ = stdin_thread.join();
        let _ = proc_out_thread.join();
        unsafe { un_app_proc_free(proc_ptr) };
    } else {
        unsafe { libc::_exit(latched_status) };
    }

    // Step 2: stop guest and wait for guest end + console/stdout/stderr drains until D.
    unsafe { un_app_stop(app) };
    let mut console_done = false;
    let mut stdout_done = false;
    let mut stderr_done = false;
    while (!guest_ended || !console_done || !stdout_done || !stderr_done) && Instant::now() < deadline {
        let mut pfds = [
            libc::pollfd { fd: if guest_ended { -1 } else { end_rd }, events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: if console_done { -1 } else { console_done_rd }, events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: if stdout_done { -1 } else { stdout_done_rd }, events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: if stderr_done { -1 } else { stderr_done_rd }, events: libc::POLLIN, revents: 0 },
        ];
        let prc = unsafe { libc::poll(pfds.as_mut_ptr(), 4, poll_timeout_ms(Some(deadline))) };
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
        if !console_done && (pfds[1].revents & libc::POLLIN) != 0 {
            let mut b = [0u8; 16];
            let _ = drain_pipe_nonblock(console_done_rd, &mut b);
            console_done = true;
        }
        if !stdout_done && (pfds[2].revents & libc::POLLIN) != 0 {
            let mut b = [0u8; 16];
            let _ = drain_pipe_nonblock(stdout_done_rd, &mut b);
            stdout_done = true;
        }
        if !stderr_done && (pfds[3].revents & libc::POLLIN) != 0 {
            let mut b = [0u8; 16];
            let _ = drain_pipe_nonblock(stderr_done_rd, &mut b);
            stderr_done = true;
        }
        if !guest_ended && unsafe { un_app_ended(app, ptr::null_mut()) } != 0 {
            guest_ended = true;
        }
    }

    if guest_ended && console_done && stdout_done && stderr_done {
        let _ = console_thread.join();
        let _ = stdout_thread.join();
        let _ = stderr_thread.join();
        unsafe {
            un_app_free(app);
            libc::close(end_wr);
            libc::close(end_rd);
            libc::close(console_done_rd);
            libc::close(proc_done_rd);
            libc::close(stdin_stop_rd);
            libc::close(stdin_stop_wr);
            libc::close(stdin_done_rd);
            libc::close(stdout_done_rd);
            libc::close(stderr_done_rd);
            SIG_PIPE_WR.store(-1, Ordering::SeqCst);
            libc::close(sig_wr);
            libc::close(sig_rd);
        }
        process::exit(latched_status);
    } else {
        unsafe { libc::_exit(latched_status) };
    }
}
