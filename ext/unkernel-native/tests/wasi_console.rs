//! Task 4.1: standalone WASI (args, clocks, random, fd/prestat/path_open)
//! and console C module tests (design D8).

use std::{
    ffi::{CStr, CString},
    ptr, thread,
};
use unkernel_native::ffi::*;

const ESUCCESS: u32 = 0;
const EAGAIN: u32 = 6;
const EBADF: u32 = 8;
const EFAULT: u32 = 21;
const EINVAL: u32 = 28;
const ENOENT: u32 = 44;
const ENOTDIR: u32 = 54;
const EROFS: u32 = 69;

const OFLAGS_CREAT: u32 = 1;
const OFLAGS_DIRECTORY: u32 = 2;
const OFLAGS_TRUNC: u32 = 8;

struct Wasi(*mut UnWasi);
impl Wasi {
    fn new(cmdline: Option<&str>, wait: *mut UnWaitState) -> Self {
        let cstr = cmdline.map(|s| CString::new(s).unwrap());
        let p = unsafe { un_wasi_new(cstr.as_ref().map_or(ptr::null(), |c| c.as_ptr()), wait) };
        assert!(!p.is_null());
        Self(p)
    }
}
impl Drop for Wasi {
    fn drop(&mut self) {
        unsafe { un_wasi_free(self.0) };
    }
}

#[derive(Clone, Copy)]
struct WasiHandle(*mut UnWasi);
unsafe impl Send for WasiHandle {}
impl WasiHandle {
    fn ptr(self) -> *mut UnWasi {
        self.0
    }
}

fn read_u32(mem: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(mem[off..off + 4].try_into().unwrap())
}

fn read_u64(mem: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(mem[off..off + 8].try_into().unwrap())
}

fn write_iov(mem: &mut [u8], off: usize, ptr: u32, len: u32) {
    mem[off..off + 4].copy_from_slice(&ptr.to_le_bytes());
    mem[off + 4..off + 8].copy_from_slice(&len.to_le_bytes());
}

#[test]
fn args_sizes_get_and_args_get() {
    let mut mem = vec![0u8; 4096];

    // With cmdline -> ["vmlinux", "console=hvc0 rdinit=/init"].
    let w = Wasi::new(Some("console=hvc0 rdinit=/init"), ptr::null_mut());
    assert_eq!(unsafe { un_wasi_args_sizes_get(w.0, mem.as_mut_ptr(), mem.len(), 0, 4) }, ESUCCESS);
    assert_eq!(read_u32(&mem, 0), 2);
    assert_eq!(read_u32(&mem, 4), (b"vmlinux\0".len() + b"console=hvc0 rdinit=/init\0".len()) as u32);

    assert_eq!(unsafe { un_wasi_args_get(w.0, mem.as_mut_ptr(), mem.len(), 64, 128) }, ESUCCESS);
    let p0 = read_u32(&mem, 64) as usize;
    let p1 = read_u32(&mem, 68) as usize;
    assert_eq!(p0, 128);
    assert_eq!(unsafe { CStr::from_ptr(mem[p0..].as_ptr().cast()) }.to_str().unwrap(), "vmlinux");
    assert_eq!(
        unsafe { CStr::from_ptr(mem[p1..].as_ptr().cast()) }.to_str().unwrap(),
        "console=hvc0 rdinit=/init"
    );

    // Without cmdline -> ["vmlinux"].
    let w2 = Wasi::new(None, ptr::null_mut());
    assert_eq!(unsafe { un_wasi_args_sizes_get(w2.0, mem.as_mut_ptr(), mem.len(), 0, 4) }, ESUCCESS);
    assert_eq!(read_u32(&mem, 0), 1);
    assert_eq!(read_u32(&mem, 4), b"vmlinux\0".len() as u32);

    // Out-of-bounds -> EFAULT.
    assert_eq!(unsafe { un_wasi_args_sizes_get(w2.0, mem.as_mut_ptr(), mem.len(), 4094, 4) }, EFAULT);
}

#[test]
fn clocks_and_random() {
    let w = Wasi::new(None, ptr::null_mut());
    let mut mem = vec![0u8; 4096];

    assert_eq!(unsafe { un_wasi_clock_time_get(w.0, mem.as_mut_ptr(), mem.len(), 0, 0, 0) }, ESUCCESS);
    let rt = read_u64(&mem, 0);
    assert!(rt > 1_700_000_000_000_000_000, "unexpected realtime: {rt}");

    assert_eq!(unsafe { un_wasi_clock_time_get(w.0, mem.as_mut_ptr(), mem.len(), 1, 0, 8) }, ESUCCESS);
    assert_eq!(unsafe { un_wasi_clock_time_get(w.0, mem.as_mut_ptr(), mem.len(), 1, 0, 16) }, ESUCCESS);
    assert!(read_u64(&mem, 16) >= read_u64(&mem, 8));

    assert_eq!(unsafe { un_wasi_clock_time_get(w.0, mem.as_mut_ptr(), mem.len(), 3, 0, 24) }, ESUCCESS);
    assert_eq!(unsafe { un_wasi_clock_time_get(w.0, mem.as_mut_ptr(), mem.len(), 4, 0, 24) }, EINVAL);
    assert_eq!(unsafe { un_wasi_clock_time_get(w.0, mem.as_mut_ptr(), mem.len(), 0, 0, 4092) }, EFAULT);

    assert_eq!(unsafe { un_wasi_random_get(mem.as_mut_ptr(), mem.len(), 64, 64) }, ESUCCESS);
    assert!(mem[64..128].iter().any(|&b| b != 0), "64 random bytes were all zero");
    assert_eq!(unsafe { un_wasi_random_get(mem.as_mut_ptr(), mem.len(), 4080, 32) }, EFAULT);
}

#[test]
fn console_stdout_stderr_stdin_and_size() {
    let wait = unsafe { un_wait_new() };
    assert!(!wait.is_null());
    let w = Wasi::new(None, wait);
    let mut mem = vec![0u8; 8192];

    // Scatter-gather write to stdout (fd 1).
    mem[100..106].copy_from_slice(b"hello ");
    mem[200..206].copy_from_slice(b"world\n");
    write_iov(&mut mem, 0, 100, 6);
    write_iov(&mut mem, 8, 200, 6);
    assert_eq!(unsafe { un_wasi_fd_write(w.0, mem.as_mut_ptr(), mem.len(), 1, 0, 2, 32) }, ESUCCESS);
    assert_eq!(read_u32(&mem, 32), 12);

    let mut out = [0u8; 32];
    let n = unsafe { un_wasi_take_console_out(w.0, out.as_mut_ptr(), out.len()) };
    assert_eq!(&out[..n], b"hello world\n");

    // Rolling 4096-byte stderr buffer (fd 2).
    mem[512..512 + 5000].fill(b'A');
    mem[512 + 4990..512 + 5000].copy_from_slice(b"PANIC_TAIL");
    write_iov(&mut mem, 0, 512, 5000);
    assert_eq!(unsafe { un_wasi_fd_write(w.0, mem.as_mut_ptr(), mem.len(), 2, 0, 1, 32) }, ESUCCESS);
    let mut err_buf = vec![0u8; 4097];
    let en = unsafe { un_wasi_stderr_copy(w.0, err_buf.as_mut_ptr().cast(), err_buf.len()) };
    assert_eq!(en, 4096);
    assert!(std::str::from_utf8(&err_buf[..en]).unwrap().ends_with("PANIC_TAIL"));

    // Cannot write to stdin (0) or dir (3).
    assert_eq!(unsafe { un_wasi_fd_write(w.0, mem.as_mut_ptr(), mem.len(), 0, 0, 1, 32) }, EBADF);
    assert_eq!(unsafe { un_wasi_fd_write(w.0, mem.as_mut_ptr(), mem.len(), 3, 0, 1, 32) }, EBADF);

    // Empty stdin -> EAGAIN.
    write_iov(&mut mem, 0, 100, 16);
    assert_eq!(unsafe { un_wasi_fd_read(w.0, mem.as_mut_ptr(), mem.len(), 0, 0, 1, 32) }, EAGAIN);

    // Push stdin from host and read across two iovecs.
    assert_eq!(unsafe { un_wasi_push_stdin(w.0, b"abcdef".as_ptr(), 6) }, 0);
    assert_eq!(unsafe { un_wasi_stdin_queued(w.0) }, 6);
    write_iov(&mut mem, 0, 100, 2);
    write_iov(&mut mem, 8, 200, 10);
    assert_eq!(unsafe { un_wasi_fd_read(w.0, mem.as_mut_ptr(), mem.len(), 0, 0, 2, 32) }, ESUCCESS);
    assert_eq!(read_u32(&mem, 32), 6);
    assert_eq!(&mem[100..102], b"ab");
    assert_eq!(&mem[200..204], b"cdef");
    assert_eq!(unsafe { un_wasi_stdin_queued(w.0) }, 0);

    // Console size packing (rows << 16 | cols), ignoring zero dims.
    assert_eq!(unsafe { un_wasi_console_size(w.0) }, 0);
    unsafe { un_wasi_set_console_size(w.0, 100, 30) };
    assert_eq!(unsafe { un_wasi_console_size(w.0) }, (30 << 16) | 100);
    unsafe { un_wasi_set_console_size(w.0, 0, 40) };
    assert_eq!(unsafe { un_wasi_console_size(w.0) }, (30 << 16) | 100);

    drop(w);
    unsafe { un_wait_free(wait) };
}

#[test]
fn preopened_dir_and_file_io() {
    let w = Wasi::new(None, ptr::null_mut());
    let payload = b"0123456789abcdef";
    let name = CString::new("initrd").unwrap();
    assert_eq!(unsafe { un_wasi_add_file(w.0, name.as_ptr(), payload.as_ptr(), payload.len()) }, 0);

    let mut mem = vec![0u8; 4096];

    // prestat on fd 3 ("/"), EBADF on others.
    assert_eq!(unsafe { un_wasi_fd_prestat_get(w.0, mem.as_mut_ptr(), mem.len(), 3, 0) }, ESUCCESS);
    assert_eq!(read_u32(&mem, 0), 0); // PREOPENTYPE_DIR
    assert_eq!(read_u32(&mem, 4), 1); // strlen("/")
    assert_eq!(unsafe { un_wasi_fd_prestat_dir_name(w.0, mem.as_mut_ptr(), mem.len(), 3, 16, 1) }, ESUCCESS);
    assert_eq!(mem[16], b'/');
    assert_eq!(unsafe { un_wasi_fd_prestat_get(w.0, mem.as_mut_ptr(), mem.len(), 4, 0) }, EBADF);

    // path_open errors.
    mem[64..72].copy_from_slice(b"./initrd");
    assert_eq!(
        unsafe { un_wasi_path_open(w.0, mem.as_mut_ptr(), mem.len(), 0, 0, 64, 8, 0, 0, 0, 0, 128) },
        ENOTDIR
    );
    assert_eq!(
        unsafe { un_wasi_path_open(w.0, mem.as_mut_ptr(), mem.len(), 9, 0, 64, 8, 0, 0, 0, 0, 128) },
        EBADF
    );
    assert_eq!(
        unsafe {
            un_wasi_path_open(w.0, mem.as_mut_ptr(), mem.len(), 3, 0, 64, 8, OFLAGS_CREAT, 0, 0, 0, 128)
        },
        EROFS
    );
    assert_eq!(
        unsafe {
            un_wasi_path_open(w.0, mem.as_mut_ptr(), mem.len(), 3, 0, 64, 8, OFLAGS_TRUNC, 0, 0, 0, 128)
        },
        EROFS
    );
    assert_eq!(
        unsafe {
            un_wasi_path_open(w.0, mem.as_mut_ptr(), mem.len(), 3, 0, 64, 8, OFLAGS_DIRECTORY, 0, 0, 0, 128)
        },
        ENOTDIR
    );
    mem[80..87].copy_from_slice(b"missing");
    assert_eq!(
        unsafe { un_wasi_path_open(w.0, mem.as_mut_ptr(), mem.len(), 3, 0, 80, 7, 0, 0, 0, 0, 128) },
        ENOENT
    );

    // Open "./initrd" -> fd 4.
    assert_eq!(
        unsafe { un_wasi_path_open(w.0, mem.as_mut_ptr(), mem.len(), 3, 0, 64, 8, 0, 0, 0, 0, 128) },
        ESUCCESS
    );
    let fd = read_u32(&mem, 128);
    assert_eq!(fd, 4);

    // filestat on fd 0 (char), fd 3 (dir), fd 4 (regular file, size 16).
    assert_eq!(unsafe { un_wasi_fd_filestat_get(w.0, mem.as_mut_ptr(), mem.len(), 0, 256) }, ESUCCESS);
    assert_eq!(mem[256 + 16], 2);
    assert_eq!(unsafe { un_wasi_fd_filestat_get(w.0, mem.as_mut_ptr(), mem.len(), 3, 256) }, ESUCCESS);
    assert_eq!(mem[256 + 16], 3);
    assert_eq!(unsafe { un_wasi_fd_filestat_get(w.0, mem.as_mut_ptr(), mem.len(), fd, 256) }, ESUCCESS);
    assert_eq!(mem[256 + 16], 4);
    assert_eq!(read_u64(&mem, 256 + 24), 1);
    assert_eq!(read_u64(&mem, 256 + 32), payload.len() as u64);

    // Read file in two chunks, then EOF.
    write_iov(&mut mem, 0, 512, 10);
    assert_eq!(unsafe { un_wasi_fd_read(w.0, mem.as_mut_ptr(), mem.len(), fd, 0, 1, 32) }, ESUCCESS);
    assert_eq!(read_u32(&mem, 32), 10);
    assert_eq!(&mem[512..522], &payload[..10]);

    write_iov(&mut mem, 0, 512, 10);
    assert_eq!(unsafe { un_wasi_fd_read(w.0, mem.as_mut_ptr(), mem.len(), fd, 0, 1, 32) }, ESUCCESS);
    assert_eq!(read_u32(&mem, 32), 6);
    assert_eq!(&mem[512..518], &payload[10..]);

    write_iov(&mut mem, 0, 512, 10);
    assert_eq!(unsafe { un_wasi_fd_read(w.0, mem.as_mut_ptr(), mem.len(), fd, 0, 1, 32) }, ESUCCESS);
    assert_eq!(read_u32(&mem, 32), 0);

    // Close fd 4; standard fds cannot be closed.
    assert_eq!(unsafe { un_wasi_fd_close(w.0, 0) }, EBADF);
    assert_eq!(unsafe { un_wasi_fd_close(w.0, 3) }, EBADF);
    assert_eq!(unsafe { un_wasi_fd_close(w.0, fd) }, ESUCCESS);
    assert_eq!(unsafe { un_wasi_fd_close(w.0, fd) }, EBADF);
}

/// Two-thread stress test (PR #28 review): an app thread pushes single bytes
/// while the kernel thread reads concurrently; at quiescence `poll_oneoff`'s
/// observed `stdin_queued` count must equal `un_wasi_stdin_queued` (no stale
/// publish / lost wakeup).
#[test]
fn stdin_wait_sync_under_concurrent_push_and_read() {
    const TOTAL: usize = 5000;
    let wait = unsafe { un_wait_new() };
    assert!(!wait.is_null());
    let w = Wasi::new(None, wait);

    let h = WasiHandle(w.0);
    let producer = thread::spawn(move || {
        for i in 0..TOTAL {
            let b = (i & 0xff) as u8;
            assert_eq!(unsafe { un_wasi_push_stdin(h.ptr(), &b, 1) }, 0);
        }
    });

    let mut mem = vec![0u8; 4096];
    write_iov(&mut mem, 0, 128, 1);
    let mut read_total = 0usize;
    // Read roughly half concurrently while the producer is pushing.
    while read_total < TOTAL / 2 {
        let rc = unsafe { un_wasi_fd_read(w.0, mem.as_mut_ptr(), mem.len(), 0, 0, 1, 32) };
        if rc == ESUCCESS {
            read_total += read_u32(&mem, 32) as usize;
        } else {
            assert_eq!(rc, EAGAIN);
            thread::yield_now();
        }
    }
    producer.join().unwrap();

    // At quiescence: check un_wait's stdin_queued via poll_oneoff FD_READ matches un_wasi_stdin_queued.
    let expected_remaining = TOTAL - read_total;
    assert_eq!(unsafe { un_wasi_stdin_queued(w.0) }, expected_remaining);

    // Subscription 0: FD_READ on fd 0; Subscription 1: 0-ns clock so poll_oneoff never blocks.
    mem[256..256 + 96].fill(0);
    mem[256..264].copy_from_slice(&1u64.to_le_bytes());
    mem[256 + 8] = 1; // EVENTTYPE_FD_READ
    mem[256 + 16..256 + 20].copy_from_slice(&0u32.to_le_bytes()); // fd 0
    mem[256 + 48..256 + 56].copy_from_slice(&2u64.to_le_bytes());
    mem[256 + 48 + 8] = 0; // EVENTTYPE_CLOCK (monotonic, timeout 0)
    mem[256 + 48 + 16..256 + 48 + 20].copy_from_slice(&1u32.to_le_bytes());

    let rc = unsafe { un_poll_oneoff(wait, mem.as_mut_ptr(), mem.len(), 256, 512, 2, 1024) };
    assert_eq!(rc, ESUCCESS);
    let nevents = read_u32(&mem, 1024);
    assert_eq!(nevents, 2, "expected FD_READ + clock events when {expected_remaining} bytes remain");
    assert_eq!(read_u64(&mem, 512), 1); // userdata 1 (FD_READ)
    assert_eq!(read_u64(&mem, 512 + 16), expected_remaining as u64);

    // Drain the rest and confirm FD_READ is no longer ready (only the clock event fires).
    write_iov(&mut mem, 0, 128, 64);
    while read_total < TOTAL {
        let rc = unsafe { un_wasi_fd_read(w.0, mem.as_mut_ptr(), mem.len(), 0, 0, 1, 32) };
        assert_eq!(rc, ESUCCESS);
        read_total += read_u32(&mem, 32) as usize;
    }
    assert_eq!(unsafe { un_wasi_stdin_queued(w.0) }, 0);
    let rc2 = unsafe { un_poll_oneoff(wait, mem.as_mut_ptr(), mem.len(), 256, 512, 2, 1024) };
    assert_eq!(rc2, ESUCCESS);
    assert_eq!(read_u32(&mem, 1024), 1, "only clock event should fire when stdin is empty");
    assert_eq!(read_u64(&mem, 512), 2); // userdata 2 (CLOCK)

    drop(w);
    unsafe { un_wait_free(wait) };
}

/// Codex PR #28 review (1), (2), (3):
/// - multi-iovec stdin read with valid-then-invalid iovec consumes 0 bytes and
///   keeps poll_oneoff's queued count intact;
/// - iovec descriptors are snapshotted before copying (overlapping dest);
/// - EBADF / ENOTDIR / EROFS / EINVAL(clock id) precede EFAULT on pointers.
#[test]
fn iovec_validation_snapshot_and_errno_order() {
    let wait = unsafe { un_wait_new() };
    assert!(!wait.is_null());
    let w = Wasi::new(None, wait);
    let mut mem = vec![0u8; 4096];

    // (1) Valid-then-invalid multi-iovec stdin read must return EFAULT without
    // consuming any bytes or desynchronizing poll_oneoff.
    assert_eq!(unsafe { un_wasi_push_stdin(w.0, b"123456".as_ptr(), 6) }, 0);
    write_iov(&mut mem, 0, 128, 3);      // valid
    write_iov(&mut mem, 8, 4090, 16);    // out of bounds!
    assert_eq!(unsafe { un_wasi_fd_read(w.0, mem.as_mut_ptr(), mem.len(), 0, 0, 2, 32) }, EFAULT);
    assert_eq!(unsafe { un_wasi_stdin_queued(w.0) }, 6);

    // poll_oneoff FD_READ must still see all 6 bytes.
    mem[256..256 + 48].fill(0);
    mem[256..264].copy_from_slice(&9u64.to_le_bytes());
    mem[256 + 8] = 1; // EVENTTYPE_FD_READ, fd 0
    assert_eq!(unsafe { un_poll_oneoff(wait, mem.as_mut_ptr(), mem.len(), 256, 512, 1, 1024) }, ESUCCESS);
    assert_eq!(read_u32(&mem, 1024), 1);
    assert_eq!(read_u64(&mem, 512 + 16), 6);

    // (2) Overlapping destination: iov[0] overwrites iov[1]'s descriptor bytes
    // in guest memory, but iov[1] must still write to its snapshotted address.
    write_iov(&mut mem, 0, 8, 4);    // writes 4 bytes right onto iov[1] at offset 8!
    write_iov(&mut mem, 8, 200, 2);  // snapshotted before iov[0] overwrites offset 8
    assert_eq!(unsafe { un_wasi_fd_read(w.0, mem.as_mut_ptr(), mem.len(), 0, 0, 2, 32) }, ESUCCESS);
    assert_eq!(read_u32(&mem, 32), 6);
    assert_eq!(&mem[8..12], b"1234");
    assert_eq!(&mem[200..202], b"56");

    // (3) Errno order: invalid fd / dirfd / flags / clock id return their
    // semantic errno even when output/input pointers are out of bounds.
    let bad_ptr = 4096u32;
    assert_eq!(unsafe { un_wasi_clock_time_get(w.0, mem.as_mut_ptr(), mem.len(), 4, 0, bad_ptr) }, EINVAL);
    assert_eq!(unsafe { un_wasi_fd_write(w.0, mem.as_mut_ptr(), mem.len(), 0, bad_ptr, 1, bad_ptr) }, EBADF);
    assert_eq!(unsafe { un_wasi_fd_read(w.0, mem.as_mut_ptr(), mem.len(), 99, bad_ptr, 1, bad_ptr) }, EBADF);
    assert_eq!(unsafe { un_wasi_fd_filestat_get(w.0, mem.as_mut_ptr(), mem.len(), 99, bad_ptr) }, EBADF);
    assert_eq!(unsafe { un_wasi_fd_prestat_get(w.0, mem.as_mut_ptr(), mem.len(), 0, bad_ptr) }, EBADF);
    assert_eq!(unsafe { un_wasi_fd_prestat_dir_name(w.0, mem.as_mut_ptr(), mem.len(), 0, bad_ptr, 4) }, EBADF);
    assert_eq!(
        unsafe { un_wasi_path_open(w.0, mem.as_mut_ptr(), mem.len(), 0, 0, bad_ptr, 4, 0, 0, 0, 0, bad_ptr) },
        ENOTDIR
    );
    assert_eq!(
        unsafe { un_wasi_path_open(w.0, mem.as_mut_ptr(), mem.len(), 99, 0, bad_ptr, 4, 0, 0, 0, 0, bad_ptr) },
        EBADF
    );
    assert_eq!(
        unsafe {
            un_wasi_path_open(w.0, mem.as_mut_ptr(), mem.len(), 3, 0, bad_ptr, 4, OFLAGS_CREAT, 0, 0, 0, bad_ptr)
        },
        EROFS
    );

    drop(w);
    unsafe { un_wait_free(wait) };
}
