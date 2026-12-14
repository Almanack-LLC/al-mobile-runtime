//! The Android implementation: directories through JNI, bundle extraction,
//! stdio, `node::Start` on its own thread, readiness handshake, and the
//! Unix-socket bridge client.

use std::ffi::{CString, c_char, c_int};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::fd::FromRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use jni::JNIEnv;
use jni::objects::{JObject, JString};

const READY_TIMEOUT: Duration = Duration::from_secs(60);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const WRITE_QUEUE_CAP: usize = 1024;
const NODE_STACK: usize = 8 * 1024 * 1024;
const HEAP_MIB: u32 = 192;
const BUNDLE_ASSET: &str = "nodejs-project.tar";
const STAMP_ASSET: &str = "nodejs-project.sha256";
const MAX_FRAME: usize = 64 * 1024;

#[derive(Clone)]
struct ReadyInfo {
    socket: String,
    token: String,
}

enum State {
    Idle,
    Starting { generation: u64 },
    Ready(ReadyInfo),
    Fatal(String),
}

struct Machine {
    state: State,
    generation: u64,
}

struct Conn {
    id: u64,
    reader: Arc<Mutex<BufReader<UnixStream>>>,
    tx: SyncSender<String>,
    /// Separate clone used solely for lock-free teardown even if a write is blocked.
    shutdown_handle: UnixStream,
}

impl Conn {
    fn teardown(&self) {
        let _ = self.shutdown_handle.shutdown(Shutdown::Both);
    }
}

struct ConnSlot {
    next_id: u64,
    active: Option<Arc<Conn>>,
}

static MACHINE: Mutex<Machine> = Mutex::new(Machine { state: State::Idle, generation: 0 });
static CHANGED: Condvar = Condvar::new();
static CONN: Mutex<ConnSlot> = Mutex::new(ConnSlot { next_id: 0, active: None });

/// An attempt's failure: retryable before `node::Start` was called,
/// permanent after.
enum Failure {
    Retryable(String),
    Fatal(String),
}

fn ready_json(info: &ReadyInfo) -> String {
    serde_json::json!({ "socket": info.socket }).to_string()
}

pub fn start() -> Result<String, String> {
    let deadline = Instant::now() + READY_TIMEOUT;
    let mut m = MACHINE.lock().unwrap();
    let generation = loop {
        match &m.state {
            State::Ready(info) => return Ok(ready_json(info)),
            State::Fatal(e) => return Err(e.clone()),
            State::Starting { .. } => {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err("node-host: startup timed out (retryable)".to_owned());
                }
                m = CHANGED.wait_timeout(m, left).unwrap().0;
            }
            State::Idle => {
                m.generation += 1;
                let generation = m.generation;
                m.state = State::Starting { generation };
                break generation;
            }
        }
    };
    drop(m);

    let outcome = attempt(generation);

    let mut m = MACHINE.lock().unwrap();
    let current = matches!(m.state, State::Starting { generation: g } if g == generation);
    let result = match outcome {
        Ok(info) => {
            let json = ready_json(&info);
            if current {
                m.state = State::Ready(info);
            }
            Ok(json)
        }
        Err(Failure::Retryable(e)) => {
            log::warn!(target: "node-host", "start failed (retryable): {e}");
            if current {
                m.state = State::Idle;
            }
            Err(e)
        }
        Err(Failure::Fatal(e)) => {
            log::error!(target: "node-host", "start failed: {e}");
            m.state = State::Fatal(e.clone());
            Err(e)
        }
    };
    CHANGED.notify_all();
    result
}

pub fn connect() -> Result<(), String> {
    let info = {
        let m = MACHINE.lock().unwrap();
        match &m.state {
            State::Ready(info) => info.clone(),
            State::Fatal(e) => return Err(e.clone()),
            _ => return Err("node-host: Node is not started".to_owned()),
        }
    };

    let mut write_stream = UnixStream::connect(&info.socket)
        .map_err(|e| format!("node-host: connect {}: {e}", info.socket))?;
    write_stream
        .set_write_timeout(Some(WRITE_TIMEOUT))
        .map_err(|e| format!("node-host: write timeout: {e}"))?;
    let auth = serde_json::json!({ "t": "auth", "token": info.token }).to_string();
    write_stream
        .write_all(auth.as_bytes())
        .and_then(|_| write_stream.write_all(b"\n"))
        .and_then(|_| write_stream.flush())
        .map_err(|e| format!("node-host: auth write: {e}"))?;

    let read_stream = write_stream.try_clone().map_err(|e| format!("node-host: clone read: {e}"))?;
    let shutdown_handle = write_stream.try_clone().map_err(|e| format!("node-host: clone shutdown: {e}"))?;
    let (tx, rx) = mpsc::sync_channel::<String>(WRITE_QUEUE_CAP);

    std::thread::Builder::new()
        .name("node-bridge-tx".to_owned())
        .spawn(move || {
            for line in rx {
                if write_stream
                    .write_all(line.as_bytes())
                    .and_then(|_| write_stream.write_all(b"\n"))
                    .and_then(|_| write_stream.flush())
                    .is_err()
                {
                    let _ = write_stream.shutdown(Shutdown::Both);
                    break;
                }
            }
        })
        .map_err(|e| format!("node-host: spawn writer: {e}"))?;

    let prev = {
        let mut slot = CONN.lock().unwrap();
        slot.next_id += 1;
        let conn = Arc::new(Conn {
            id: slot.next_id,
            reader: Arc::new(Mutex::new(BufReader::new(read_stream))),
            tx,
            shutdown_handle,
        });
        slot.active.replace(conn)
    };
    if let Some(old) = prev {
        old.teardown();
    }
    Ok(())
}

fn close_if_current(conn: &Arc<Conn>) {
    conn.teardown();
    let mut slot = CONN.lock().unwrap();
    if slot.active.as_ref().is_some_and(|c| c.id == conn.id) {
        slot.active = None;
    }
}

pub fn read() -> Result<Option<String>, String> {
    let conn = {
        let slot = CONN.lock().unwrap();
        match slot.active.as_ref() {
            Some(c) => Arc::clone(c),
            None => return Ok(None),
        }
    };

    let mut r = conn.reader.lock().unwrap();
    let mut buf = Vec::new();
    let mut limited = (&mut *r).take((MAX_FRAME + 1) as u64);
    let n = limited.read_until(b'\n', &mut buf).map_err(|e| {
        close_if_current(&conn);
        format!("node-host: read: {e}")
    })?;
    if n == 0 {
        return Ok(None);
    }
    if !buf.ends_with(b"\n") {
        close_if_current(&conn);
        if buf.len() > MAX_FRAME {
            return Err("node-host: incoming frame exceeded 64 KiB".to_owned());
        }
        return Err("node-host: unexpected EOF before LF".to_owned());
    }
    buf.pop(); // strip LF
    if buf.len() > MAX_FRAME {
        close_if_current(&conn);
        return Err("node-host: incoming frame exceeded 64 KiB".to_owned());
    }
    let text = String::from_utf8(buf).map_err(|e| {
        close_if_current(&conn);
        format!("node-host: utf8: {e}")
    })?;
    Ok(Some(text))
}

pub fn write(line: String) -> Result<(), String> {
    if line.len() > MAX_FRAME {
        return Err("node-host: outgoing frame exceeds 64 KiB".to_owned());
    }
    if line.contains('\n') || line.contains('\r') {
        return Err("node-host: outgoing frame must not contain newlines".to_owned());
    }
    // Enqueue synchronously under the active slot so JS submission order is
    // strictly preserved and bound to the current connection only.
    let slot = CONN.lock().unwrap();
    let conn = slot.active.as_ref().ok_or_else(|| "node-host: not connected".to_owned())?;
    match conn.tx.try_send(line) {
        Ok(()) => Ok(()),
        Err(TrySendError::Full(_)) => Err("node-host: outgoing write queue full".to_owned()),
        Err(TrySendError::Disconnected(_)) => Err("node-host: connection closed".to_owned()),
    }
}

pub fn close() -> Result<(), String> {
    let prev = CONN.lock().unwrap().active.take();
    if let Some(old) = prev {
        old.teardown();
    }
    Ok(())
}

/// Called by the Node thread when `node::Start` returns: Node cannot run again.
fn node_returned(code: c_int) {
    log::error!(target: "node-host", "node::Start returned {code}; the runtime is gone until the app restarts");
    let _ = close();
    let mut m = MACHINE.lock().unwrap();
    m.state = State::Fatal(format!("node-host: Node exited ({code}); restart the app"));
    CHANGED.notify_all();
}

struct Dirs {
    no_backup: PathBuf,
    cache: PathBuf,
}

fn attempt(generation: u64) -> Result<ReadyInfo, Failure> {
    let r = |e: String| Failure::Retryable(format!("node-host: {e}"));

    let context = ndk_context::android_context();
    // SAFETY: the VM lives as long as the process.
    let vm = unsafe { jni::JavaVM::from_raw(context.vm().cast()) }.map_err(|e| r(format!("JavaVM: {e}")))?;
    let mut env = vm.attach_current_thread().map_err(|e| r(format!("attach: {e}")))?;
    // SAFETY: a global reference NSH keeps for the life of the process.
    let app = unsafe { JObject::from_raw(context.context().cast()) };

    let dirs = Dirs {
        no_backup: java_dir(&mut env, &app, "getNoBackupFilesDir").map_err(r)?,
        cache: java_dir(&mut env, &app, "getCacheDir").map_err(r)?,
    };
    let node_dir = dirs.no_backup.join("node");
    let bundle = extract_bundle(&mut env, &app, &node_dir).map_err(r)?;

    let run_dir = node_dir.join("run");
    let _ = fs::remove_dir_all(&run_dir);
    let tmp_dir = dirs.cache.join("node-tmp");
    let cache_dir = dirs.cache.join("node-compile-cache");
    for d in [&run_dir, &tmp_dir, &cache_dir] {
        fs::create_dir_all(d).map_err(|e| r(format!("mkdir {}: {e}", d.display())))?;
    }
    let token = random_hex(32).map_err(r)?;
    let nonce = random_hex(16).map_err(r)?;

    setup_stdio().map_err(r)?;

    let args = vec![
        "node".to_owned(),
        format!("--max-old-space-size={HEAP_MIB}"),
        bundle.join("main.mjs").display().to_string(),
        format!("--token={token}"),
        format!("--nonce={nonce}"),
        format!("--run-dir={}", run_dir.display()),
        format!("--tmp-dir={}", tmp_dir.display()),
        format!("--home={}", dirs.no_backup.display()),
        format!("--compile-cache={}", cache_dir.display()),
    ];

    // The fence: only the current generation may start Node.
    {
        let m = MACHINE.lock().unwrap();
        if !matches!(m.state, State::Starting { generation: g } if g == generation) {
            return Err(Failure::Retryable("node-host: superseded attempt".to_owned()));
        }
        // From here on, failure is permanent.
        let lib = unsafe { libloading::Library::new("libnode.so") }
            .map_err(|e| Failure::Retryable(format!("node-host: dlopen libnode.so: {e}")))?;
        let lib: &'static libloading::Library = Box::leak(Box::new(lib));
        let start: NodeStart = *unsafe { lib.get::<NodeStart>(b"_ZN4node5StartEiPPc\0") }
            .map_err(|e| Failure::Retryable(format!("node-host: node::Start: {e}")))?;
        std::thread::Builder::new()
            .name("node".to_owned())
            .stack_size(NODE_STACK)
            .spawn(move || {
                let code = run_node(start, &args);
                node_returned(code);
            })
            .map_err(|e| Failure::Retryable(format!("node-host: spawn: {e}")))?;
        drop(m);
    }
    log::info!(target: "node-host", "node started from {}", bundle.display());

    let fatal = |e: String| Failure::Fatal(format!("node-host: {e}"));
    let ready = wait_ready(&run_dir.join("ready.json"), &nonce).map_err(fatal)?;
    if let Some(err) = ready.get("error") {
        return Err(fatal(format!("Node failed to start: {err}")));
    }
    let socket = ready
        .get("socket")
        .and_then(|s| s.as_str())
        .ok_or_else(|| fatal("ready.json has no socket".to_owned()))?
        .to_owned();
    Ok(ReadyInfo { socket, token })
}

type NodeStart = unsafe extern "C" fn(c_int, *mut *mut c_char) -> c_int;

/// Runs `node::Start` with argv in one contiguous buffer (libuv requires it)
/// and a NULL terminator. Both are leaked: Node keeps pointers into them.
fn run_node(start: NodeStart, args: &[String]) -> c_int {
    let mut buf = Vec::new();
    let mut offsets = Vec::new();
    for a in args {
        offsets.push(buf.len());
        buf.extend_from_slice(CString::new(a.as_str()).unwrap().as_bytes_with_nul());
    }
    let buf: &'static mut [u8] = Box::leak(buf.into_boxed_slice());
    let base = buf.as_mut_ptr();
    let mut argv: Vec<*mut c_char> = offsets.iter().map(|&o| unsafe { base.add(o) }.cast()).collect();
    argv.push(std::ptr::null_mut());
    let argv: &'static mut [*mut c_char] = Box::leak(argv.into_boxed_slice());
    unsafe { start(args.len() as c_int, argv.as_mut_ptr()) }
}

fn wait_ready(file: &Path, nonce: &str) -> Result<serde_json::Value, String> {
    let deadline = Instant::now() + READY_TIMEOUT;
    loop {
        if let Ok(text) = fs::read_to_string(file) {
            let v: serde_json::Value =
                serde_json::from_str(&text).map_err(|e| format!("ready.json: {e}"))?;
            if v.get("nonce").and_then(|n| n.as_str()) == Some(nonce) {
                return Ok(v);
            }
        }
        if let State::Fatal(e) = &MACHINE.lock().unwrap().state {
            return Err(e.clone());
        }
        if Instant::now() >= deadline {
            return Err("Node did not report ready within 60 s".to_owned());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn java_dir(env: &mut JNIEnv, app: &JObject, method: &str) -> Result<PathBuf, String> {
    let file = env
        .call_method(app, method, "()Ljava/io/File;", &[])
        .and_then(|v| v.l())
        .map_err(|e| format!("{method}: {e}"))?;
    let path = env
        .call_method(&file, "getAbsolutePath", "()Ljava/lang/String;", &[])
        .and_then(|v| v.l())
        .map_err(|e| format!("{method}.getAbsolutePath: {e}"))?;
    let path: String = env
        .get_string(&JString::from(path))
        .map_err(|e| format!("{method}: {e}"))?
        .into();
    Ok(PathBuf::from(path))
}

/// Extracts the bundle into `bundle-<sha256>/` unless it is there already.
/// Extraction goes to a temp directory renamed into place when complete.
fn extract_bundle(env: &mut JNIEnv, app: &JObject, node_dir: &Path) -> Result<PathBuf, String> {
    let assets = env
        .call_method(app, "getAssets", "()Landroid/content/res/AssetManager;", &[])
        .and_then(|v| v.l())
        .map_err(|e| format!("getAssets: {e}"))?;
    let assets_ref = env.new_global_ref(&assets).map_err(|e| format!("getAssets: {e}"))?;
    // SAFETY: the Java AssetManager is kept alive by `assets_ref` while used.
    let ptr = unsafe {
        ndk_sys::AAssetManager_fromJava(env.get_raw().cast(), assets_ref.as_obj().as_raw().cast())
    };
    let manager = unsafe {
        ndk::asset::AssetManager::from_ptr(NonNull::new(ptr).ok_or("AAssetManager_fromJava returned null")?)
    };

    let mut stamp = String::new();
    let mut asset = manager
        .open(&CString::new(STAMP_ASSET).unwrap())
        .ok_or_else(|| format!("asset {STAMP_ASSET} missing"))?;
    std::io::Read::read_to_string(&mut asset, &mut stamp).map_err(|e| format!("{STAMP_ASSET}: {e}"))?;
    let stamp = stamp.trim();
    if stamp.len() != 64 || !stamp.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("{STAMP_ASSET}: not a SHA-256"));
    }

    let bundle = node_dir.join(format!("bundle-{stamp}"));
    if bundle.join("main.mjs").is_file() {
        return Ok(bundle);
    }
    fs::create_dir_all(node_dir).map_err(|e| format!("mkdir {}: {e}", node_dir.display()))?;
    let tmp = node_dir.join(format!(".extract-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let started = Instant::now();
    let tar = manager
        .open(&CString::new(BUNDLE_ASSET).unwrap())
        .ok_or_else(|| format!("asset {BUNDLE_ASSET} missing"))?;
    tar::Archive::new(tar).unpack(&tmp).map_err(|e| {
        let _ = fs::remove_dir_all(&tmp);
        format!("extract {BUNDLE_ASSET}: {e}")
    })?;
    let _ = fs::remove_dir_all(&bundle);
    fs::rename(&tmp, &bundle).map_err(|e| format!("rename bundle: {e}"))?;
    log::info!(target: "node-host", "extracted bundle {stamp} in {} ms", started.elapsed().as_millis());

    // Older bundles are no longer used.
    if let Ok(entries) = fs::read_dir(node_dir) {
        for e in entries.flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("bundle-") && *name != *format!("bundle-{stamp}") {
                let _ = fs::remove_dir_all(e.path());
            }
        }
    }
    Ok(bundle)
}

fn random_hex(bytes: usize) -> Result<String, String> {
    let mut b = vec![0u8; bytes];
    getrandom::fill(&mut b).map_err(|e| format!("getrandom: {e}"))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// Points fd 1 and 2 at pipes whose readers drain them; with the
/// `debug-stdio` feature the lines go to the log. Done once per process.
fn setup_stdio() -> Result<(), String> {
    static DONE: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    if DONE.get().is_some() {
        return Ok(());
    }
    for (fd, name) in [(1, "stdout"), (2, "stderr")] {
        let mut p = [0 as c_int; 2];
        if unsafe { libc::pipe(p.as_mut_ptr()) } != 0 {
            return Err(format!("pipe: {}", std::io::Error::last_os_error()));
        }
        let read = unsafe { fs::File::from_raw_fd(p[0]) };
        std::thread::Builder::new()
            .name(format!("node-{name}"))
            .spawn(move || {
                for line in BufReader::new(read).lines() {
                    let Ok(line) = line else { break };
                    if cfg!(feature = "debug-stdio") {
                        log::info!(target: "node-stdio", "{name}: {line}");
                    }
                }
            })
            .map_err(|e| format!("spawn reader: {e}"))?;
        if unsafe { libc::dup2(p[1], fd) } < 0 {
            return Err(format!("dup2: {}", std::io::Error::last_os_error()));
        }
        unsafe { libc::close(p[1]) };
    }
    let _ = DONE.set(());
    Ok(())
}
