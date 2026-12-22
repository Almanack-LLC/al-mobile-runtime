//! Virtio-vsock transport unit and Alpine smoke tests (task 4.3, PR 1).

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use unkernel_native::ffi::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Header {
    src_cid: u64,
    dst_cid: u64,
    src_port: u32,
    dst_port: u32,
    len: u32,
    type_: u16,
    op: u16,
    flags: u32,
    buf_alloc: u32,
    fwd_cnt: u32,
}

fn encode_hdr(h: Header) -> [u8; UN_VSOCK_HEADER_SIZE] {
    let mut b = [0u8; UN_VSOCK_HEADER_SIZE];
    b[0..8].copy_from_slice(&h.src_cid.to_le_bytes());
    b[8..16].copy_from_slice(&h.dst_cid.to_le_bytes());
    b[16..20].copy_from_slice(&h.src_port.to_le_bytes());
    b[20..24].copy_from_slice(&h.dst_port.to_le_bytes());
    b[24..28].copy_from_slice(&h.len.to_le_bytes());
    b[28..30].copy_from_slice(&h.type_.to_le_bytes());
    b[30..32].copy_from_slice(&h.op.to_le_bytes());
    b[32..36].copy_from_slice(&h.flags.to_le_bytes());
    b[36..40].copy_from_slice(&h.buf_alloc.to_le_bytes());
    b[40..44].copy_from_slice(&h.fwd_cnt.to_le_bytes());
    b
}

fn decode_hdr(b: &[u8]) -> Header {
    assert!(b.len() >= UN_VSOCK_HEADER_SIZE);
    Header {
        src_cid: u64::from_le_bytes(b[0..8].try_into().unwrap()),
        dst_cid: u64::from_le_bytes(b[8..16].try_into().unwrap()),
        src_port: u32::from_le_bytes(b[16..20].try_into().unwrap()),
        dst_port: u32::from_le_bytes(b[20..24].try_into().unwrap()),
        len: u32::from_le_bytes(b[24..28].try_into().unwrap()),
        type_: u16::from_le_bytes(b[28..30].try_into().unwrap()),
        op: u16::from_le_bytes(b[30..32].try_into().unwrap()),
        flags: u32::from_le_bytes(b[32..36].try_into().unwrap()),
        buf_alloc: u32::from_le_bytes(b[36..40].try_into().unwrap()),
        fwd_cnt: u32::from_le_bytes(b[40..44].try_into().unwrap()),
    }
}

fn guest_send(v: *mut UnVsock, h: Header, payload: &[u8]) -> u32 {
    guest_send_with_raised(v, h, payload).0
}

fn guest_send_with_raised(v: *mut UnVsock, h: Header, payload: &[u8]) -> (u32, c_int) {
    let mut mem = vec![0u8; UN_VSOCK_HEADER_SIZE + payload.len() + 64];
    mem[0..UN_VSOCK_HEADER_SIZE].copy_from_slice(&encode_hdr(h));
    mem[UN_VSOCK_HEADER_SIZE..UN_VSOCK_HEADER_SIZE + payload.len()].copy_from_slice(payload);
    let mut raised: c_int = 0;
    let rc = unsafe {
        un_vsock_send(
            v,
            mem.as_ptr(),
            mem.len(),
            0,
            UN_VSOCK_HEADER_SIZE as u64,
            payload.len() as u32,
            &mut raised,
        )
    };
    (rc, raised)
}

fn guest_recv(v: *mut UnVsock) -> Option<(Header, Vec<u8>)> {
    let n = unsafe { un_vsock_rx_len(v) } as usize;
    if n == 0 {
        return None;
    }
    let mut mem = vec![0u8; n + 16];
    let mut out_len = 0u32;
    let rc = unsafe { un_vsock_recv(v, mem.as_mut_ptr(), mem.len(), 8, n as u32, &mut out_len) };
    assert_eq!(rc, 0);
    assert_eq!(out_len as usize, n);
    let h = decode_hdr(&mem[8..8 + UN_VSOCK_HEADER_SIZE]);
    let payload = mem[8 + UN_VSOCK_HEADER_SIZE..8 + n].to_vec();
    Some((h, payload))
}

struct VsockGuard(*mut UnVsock);
unsafe impl Send for VsockGuard {}
impl Drop for VsockGuard {
    fn drop(&mut self) {
        unsafe {
            un_vsock_detach_callbacks(self.0);
            un_vsock_shutdown(self.0);
            un_vsock_release(self.0);
        }
    }
}

struct ConnGuard(*mut UnVsockConn);
unsafe impl Send for ConnGuard {}
impl Drop for ConnGuard {
    fn drop(&mut self) {
        unsafe { un_vsock_conn_release(self.0) };
    }
}

fn make_vsock(buf_size: u32) -> VsockGuard {
    let v = unsafe { un_vsock_new(1, buf_size, None, None, ptr::null_mut()) };
    assert!(!v.is_null());
    assert_eq!(unsafe { un_vsock_init(v, UN_VSOCK_GUEST_CID as u32, 16384 + 44) }, 0);
    VsockGuard(v)
}

fn connect_pair(v: *mut UnVsock, remote_port: u32, peer_buf_alloc: u32) -> (ConnGuard, u32) {
    let v_addr = v as usize;
    let handle = thread::spawn(move || {
        let mut c: *mut UnVsockConn = ptr::null_mut();
        let rc = unsafe { un_vsock_connect(v_addr as *mut UnVsock, remote_port, 2000, &mut c) };
        (rc, c as usize)
    });

    // Wait for host's OP_REQUEST.
    let deadline = Instant::now() + Duration::from_secs(2);
    let req = loop {
        if let Some((h, _)) = guest_recv(v) {
            break h;
        }
        assert!(Instant::now() < deadline, "timed out waiting for OP_REQUEST");
        thread::sleep(Duration::from_millis(2));
    };
    assert_eq!(req.op, UN_VSOCK_OP_REQUEST);
    assert_eq!(req.dst_port, remote_port);
    let local_port = req.src_port;

    // Guest replies OP_RESPONSE.
    let resp = Header {
        src_cid: UN_VSOCK_GUEST_CID,
        dst_cid: UN_VSOCK_HOST_CID,
        src_port: remote_port,
        dst_port: local_port,
        len: 0,
        type_: UN_VSOCK_TYPE_STREAM,
        op: UN_VSOCK_OP_RESPONSE,
        flags: 0,
        buf_alloc: peer_buf_alloc,
        fwd_cnt: 0,
    };
    assert_eq!(guest_send(v, resp, &[]), 0);

    let (rc, c_addr) = handle.join().unwrap();
    assert_eq!(rc, UN_VSOCK_OK);
    let c = ConnGuard(c_addr as *mut UnVsockConn);
    assert_eq!(unsafe { un_vsock_conn_local_port(c.0) }, local_port);
    assert_eq!(unsafe { un_vsock_conn_remote_port(c.0) }, remote_port);
    (c, local_port)
}

#[test]
fn framing_validation_bounds_and_recv_truncation() {
    let v = make_vsock(0);

    // Out-of-bounds hdr_addr / data_addr -> -14 (-EFAULT).
    let mem = [0u8; 64];
    assert_eq!(unsafe { un_vsock_send(v.0, mem.as_ptr(), mem.len(), 32, 0, 0, ptr::null_mut()) }, (-14i32) as u32);
    assert_eq!(unsafe { un_vsock_send(v.0, mem.as_ptr(), mem.len(), u64::MAX - 8, 0, 0, ptr::null_mut()) }, (-14i32) as u32);
    assert_eq!(unsafe { un_vsock_send(v.0, mem.as_ptr(), mem.len(), 0, 50, 32, ptr::null_mut()) }, (-14i32) as u32);

    // Wrong dst_cid -> violation, no packet queued.
    let bad_cid = Header {
        src_cid: UN_VSOCK_GUEST_CID,
        dst_cid: 99,
        src_port: 1000,
        dst_port: 2000,
        len: 0,
        type_: UN_VSOCK_TYPE_STREAM,
        op: UN_VSOCK_OP_REQUEST,
        flags: 0,
        buf_alloc: 4096,
        fwd_cnt: 0,
    };
    assert_eq!(guest_send(v.0, bad_cid, &[]), 0);
    assert_eq!(unsafe { un_vsock_stats(v.0).violations }, 1);
    assert_eq!(unsafe { un_vsock_rx_len(v.0) }, 0);

    // Length mismatch -> violation.
    let mut bad_len = bad_cid;
    bad_len.dst_cid = UN_VSOCK_HOST_CID;
    bad_len.len = 10;
    assert_eq!(guest_send(v.0, bad_len, &[]), 0);
    assert_eq!(unsafe { un_vsock_stats(v.0).violations }, 2);

    // Non-stream type -> violation + OP_RST queued.
    let mut bad_type = bad_cid;
    bad_type.dst_cid = UN_VSOCK_HOST_CID;
    bad_type.type_ = 2;
    assert_eq!(guest_send(v.0, bad_type, &[]), 0);
    assert_eq!(unsafe { un_vsock_stats(v.0).violations }, 3);
    assert_eq!(unsafe { un_vsock_rx_len(v.0) }, UN_VSOCK_HEADER_SIZE as u32);

    // Recv with max < pkt_len truncates to max and returns full pkt_len (44).
    let mut small = [0xAAu8; 32];
    let mut out_len = 0u32;
    let rc = unsafe { un_vsock_recv(v.0, small.as_mut_ptr(), small.len(), 0, 16, &mut out_len) };
    // buf_addr == 0 drops packet and returns full length.
    assert_eq!(rc, 0);
    assert_eq!(out_len, UN_VSOCK_HEADER_SIZE as u32);
    assert_eq!(small[0], 0xAA);

    // Queue another OP_RST via non-stream type and test non-zero buf_addr truncation + out-of-bounds.
    assert_eq!(guest_send(v.0, bad_type, &[]), 0);
    let mut dst = [0xBBu8; 64];
    let rc = unsafe { un_vsock_recv(v.0, dst.as_mut_ptr(), dst.len(), 4, 16, &mut out_len) };
    assert_eq!(rc, 0);
    assert_eq!(out_len, UN_VSOCK_HEADER_SIZE as u32);
    assert_eq!(u64::from_le_bytes(dst[4..12].try_into().unwrap()), UN_VSOCK_HOST_CID);
    assert_eq!(dst[20], 0xBB, "bytes past max must not be overwritten");

    // Recv with out-of-bounds buf_addr consumes packet, writes nothing, returns -14.
    assert_eq!(guest_send(v.0, bad_type, &[]), 0);
    assert_eq!(unsafe { un_vsock_rx_len(v.0) }, UN_VSOCK_HEADER_SIZE as u32);
    let mut dst2 = [0xCCu8; 32];
    let rc = unsafe { un_vsock_recv(v.0, dst2.as_mut_ptr(), dst2.len(), 20, 44, &mut out_len) };
    assert_eq!(rc, -14);
    assert_eq!(dst2, [0xCCu8; 32]);
    assert_eq!(unsafe { un_vsock_rx_len(v.0) }, 0, "packet must be consumed on OOB recv");
}

#[test]
fn connect_refuse_timeout_and_shutdown() {
    let v = make_vsock(0);

    // 1. Refuse via OP_RST -> ECONNREFUSED.
    let v_addr = v.0 as usize;
    let t = thread::spawn(move || {
        let mut c: *mut UnVsockConn = ptr::null_mut();
        unsafe { un_vsock_connect(v_addr as *mut UnVsock, 1234, 2000, &mut c) }
    });
    let deadline = Instant::now() + Duration::from_secs(2);
    let req = loop {
        if let Some((h, _)) = guest_recv(v.0) {
            break h;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(2));
    };
    let rst = Header {
        src_cid: UN_VSOCK_GUEST_CID,
        dst_cid: UN_VSOCK_HOST_CID,
        src_port: 1234,
        dst_port: req.src_port,
        len: 0,
        type_: UN_VSOCK_TYPE_STREAM,
        op: UN_VSOCK_OP_RST,
        flags: 0,
        buf_alloc: 0,
        fwd_cnt: 0,
    };
    assert_eq!(guest_send(v.0, rst, &[]), 0);
    assert_eq!(t.join().unwrap(), UN_VSOCK_ECONNREFUSED);

    // 2. Timeout with no reply -> ETIMEDOUT + OP_RST queued.
    let mut c: *mut UnVsockConn = ptr::null_mut();
    let t0 = Instant::now();
    let rc = unsafe { un_vsock_connect(v.0, 2345, 50, &mut c) };
    assert_eq!(rc, UN_VSOCK_ETIMEDOUT);
    assert!(c.is_null());
    assert!(t0.elapsed() < Duration::from_secs(2));
    let (h1, _) = guest_recv(v.0).expect("OP_REQUEST");
    assert_eq!(h1.op, UN_VSOCK_OP_REQUEST);
    let (h2, _) = guest_recv(v.0).expect("OP_RST on timeout");
    assert_eq!(h2.op, UN_VSOCK_OP_RST);

    // 3. Shutdown while connecting -> ECONNABORTED promptly.
    let v_addr = v.0 as usize;
    let t = thread::spawn(move || {
        let mut c: *mut UnVsockConn = ptr::null_mut();
        unsafe { un_vsock_connect(v_addr as *mut UnVsock, 3456, 5000, &mut c) }
    });
    let deadline = Instant::now() + Duration::from_secs(2);
    while unsafe { un_vsock_rx_len(v.0) } == 0 {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(2));
    }
    let t0 = Instant::now();
    unsafe { un_vsock_shutdown(v.0) };
    assert_eq!(t.join().unwrap(), UN_VSOCK_ECONNABORTED);
    assert!(t0.elapsed() < Duration::from_secs(1));
    assert_eq!(unsafe { un_vsock_rx_len(v.0) }, 0, "shutdown drains to_guest queue");
}

#[test]
fn flow_control_tx_credit_and_rx_replenish_and_overflow() {
    // Use 4096 B buffer_size so RX replenish (>2048) and overflow (>4096) are fast.
    let v = make_vsock(4096);
    let (c, local_port) = connect_pair(v.0, 1022, 64);

    // TX: write 100 bytes against peer_buf_alloc = 64 -> 64 sent + OP_CREDIT_REQUEST.
    let payload = [0x42u8; 100];
    let mut queued = 0usize;
    let rc = unsafe { un_vsock_write_all_deadline(c.0, payload.as_ptr(), payload.len(), u64::MAX, &mut queued) };
    assert_eq!(rc, UN_VSOCK_OK);
    assert_eq!(queued, 100);

    let (h1, p1) = guest_recv(v.0).expect("first 64 B RW");
    assert_eq!(h1.op, UN_VSOCK_OP_RW);
    assert_eq!(p1.len(), 64);
    let (h2, _) = guest_recv(v.0).expect("OP_CREDIT_REQUEST");
    assert_eq!(h2.op, UN_VSOCK_OP_CREDIT_REQUEST);
    assert!(guest_recv(v.0).is_none());

    // Advance clock via un_vsock_tick past CREDIT_RETRY_NS (500 ms) -> retries OP_CREDIT_REQUEST.
    let next_t = unsafe { un_vsock_next_timer_ns(v.0) };
    assert_ne!(next_t, u64::MAX);
    assert_eq!(unsafe { un_vsock_tick(v.0, next_t) }, 1);
    let (h3, _) = guest_recv(v.0).expect("retried OP_CREDIT_REQUEST");
    assert_eq!(h3.op, UN_VSOCK_OP_CREDIT_REQUEST);

    // Guest sends OP_CREDIT_UPDATE freeing 64 bytes -> remaining 36 bytes flush.
    let cu = Header {
        src_cid: UN_VSOCK_GUEST_CID,
        dst_cid: UN_VSOCK_HOST_CID,
        src_port: 1022,
        dst_port: local_port,
        len: 0,
        type_: UN_VSOCK_TYPE_STREAM,
        op: UN_VSOCK_OP_CREDIT_UPDATE,
        flags: 0,
        buf_alloc: 64,
        fwd_cnt: 64,
    };
    assert_eq!(guest_send(v.0, cu, &[]), 0);
    let (h4, p4) = guest_recv(v.0).expect("remaining 36 B RW");
    assert_eq!(h4.op, UN_VSOCK_OP_RW);
    assert_eq!(p4.len(), 36);
    assert_eq!(unsafe { un_vsock_next_timer_ns(v.0) }, u64::MAX);

    // RX replenishment: guest sends 3000 bytes (> 4096/2), host reads them -> OP_CREDIT_UPDATE.
    let rx_data = vec![0x77u8; 3000];
    let rw = Header {
        src_cid: UN_VSOCK_GUEST_CID,
        dst_cid: UN_VSOCK_HOST_CID,
        src_port: 1022,
        dst_port: local_port,
        len: 3000,
        type_: UN_VSOCK_TYPE_STREAM,
        op: UN_VSOCK_OP_RW,
        flags: 0,
        buf_alloc: 64,
        fwd_cnt: 100,
    };
    assert_eq!(guest_send(v.0, rw, &rx_data), 0);
    let mut read_buf = vec![0u8; 3000];
    let mut got = 0usize;
    let rc = unsafe { un_vsock_read_deadline(c.0, read_buf.as_mut_ptr(), read_buf.len(), 0, &mut got) };
    assert_eq!(rc, UN_VSOCK_OK);
    assert_eq!(got, 3000);
    assert_eq!(read_buf, rx_data);
    let (h5, _) = guest_recv(v.0).expect("OP_CREDIT_UPDATE after reading > half buffer");
    assert_eq!(h5.op, UN_VSOCK_OP_CREDIT_UPDATE);
    assert_eq!(h5.fwd_cnt, 3000);

    // RX overflow: guest sends 4097 bytes without host reading -> OP_RST + violation.
    let big = vec![0x99u8; 4097];
    let mut rw_over = rw;
    rw_over.len = 4097;
    assert_eq!(guest_send(v.0, rw_over, &big), 0);
    assert_eq!(unsafe { un_vsock_stats(v.0).violations }, 1);
    let (h6, _) = guest_recv(v.0).expect("OP_RST on RX overflow");
    assert_eq!(h6.op, UN_VSOCK_OP_RST);
}

#[test]
fn half_close_shutdown_and_close_timeout() {
    let v = make_vsock(0);
    let (c, local_port) = connect_pair(v.0, 1022, 4096);

    // Guest sends 4 bytes then SHUT_SEND -> host reads 4 bytes then EOF (0).
    let rw = Header {
        src_cid: UN_VSOCK_GUEST_CID,
        dst_cid: UN_VSOCK_HOST_CID,
        src_port: 1022,
        dst_port: local_port,
        len: 4,
        type_: UN_VSOCK_TYPE_STREAM,
        op: UN_VSOCK_OP_RW,
        flags: 0,
        buf_alloc: 4096,
        fwd_cnt: 0,
    };
    assert_eq!(guest_send(v.0, rw, b"ping"), 0);
    let shut_send = Header { op: UN_VSOCK_OP_SHUTDOWN, flags: UN_VSOCK_SHUT_SEND, len: 0, ..rw };
    assert_eq!(guest_send(v.0, shut_send, &[]), 0);

    let mut buf = [0u8; 16];
    let mut n = 0usize;
    assert_eq!(unsafe { un_vsock_read_deadline(c.0, buf.as_mut_ptr(), buf.len(), 0, &mut n) }, UN_VSOCK_OK);
    assert_eq!(&buf[..n], b"ping");
    assert_eq!(unsafe { un_vsock_read_deadline(c.0, buf.as_mut_ptr(), buf.len(), 0, &mut n) }, UN_VSOCK_OK);
    assert_eq!(n, 0, "clean EOF after peer SHUT_SEND");

    // Guest sends SHUT_RCV too -> both shut -> host sends OP_RST and writes fail EPIPE.
    let shut_rcv = Header { op: UN_VSOCK_OP_SHUTDOWN, flags: UN_VSOCK_SHUT_RCV, len: 0, ..rw };
    assert_eq!(guest_send(v.0, shut_rcv, &[]), 0);
    let (hrst, _) = guest_recv(v.0).expect("OP_RST when both directions shut");
    assert_eq!(hrst.op, UN_VSOCK_OP_RST);
    assert_eq!(
        unsafe { un_vsock_write_all_deadline(c.0, b"x".as_ptr(), 1, 0, ptr::null_mut()) },
        UN_VSOCK_EPIPE
    );

    // Host close with silent peer arms 8 s close timer -> un_vsock_tick sends OP_RST.
    let (c2, local_port2) = connect_pair(v.0, 1022, 4096);
    unsafe { un_vsock_close(c2.0) };
    let (hsh, _) = guest_recv(v.0).expect("OP_SHUTDOWN from host close");
    assert_eq!(hsh.op, UN_VSOCK_OP_SHUTDOWN);
    assert_eq!(hsh.flags, UN_VSOCK_SHUT_RCV | UN_VSOCK_SHUT_SEND);
    // Guest sending only SHUT_SEND while host is closing must NOT trigger immediate RST.
    let peer_shut_send = Header {
        src_cid: UN_VSOCK_GUEST_CID,
        dst_cid: UN_VSOCK_HOST_CID,
        src_port: 1022,
        dst_port: local_port2,
        len: 0,
        type_: UN_VSOCK_TYPE_STREAM,
        op: UN_VSOCK_OP_SHUTDOWN,
        flags: UN_VSOCK_SHUT_SEND,
        buf_alloc: 4096,
        fwd_cnt: 0,
    };
    assert_eq!(guest_send(v.0, peer_shut_send, &[]), 0);
    assert!(guest_recv(v.0).is_none(), "SHUT_SEND alone while closing must not send OP_RST");
    let close_t = unsafe { un_vsock_next_timer_ns(v.0) };
    assert_ne!(close_t, u64::MAX);
    assert_eq!(unsafe { un_vsock_tick(v.0, close_t) }, 1);
    let (hclose_rst, _) = guest_recv(v.0).expect("OP_RST after close timeout");
    assert_eq!(hclose_rst.op, UN_VSOCK_OP_RST);

    // RST received while host is in CONN_CLOSING is a clean end (EOF), not ECONNRESET.
    let (c3, local_port3) = connect_pair(v.0, 1022, 4096);
    unsafe { un_vsock_close(c3.0) };
    let (hsh3, _) = guest_recv(v.0).expect("OP_SHUTDOWN from host close");
    assert_eq!(hsh3.op, UN_VSOCK_OP_SHUTDOWN);
    let peer_rst = Header {
        src_cid: UN_VSOCK_GUEST_CID,
        dst_cid: UN_VSOCK_HOST_CID,
        src_port: 1022,
        dst_port: local_port3,
        len: 0,
        type_: UN_VSOCK_TYPE_STREAM,
        op: UN_VSOCK_OP_RST,
        flags: 0,
        buf_alloc: 0,
        fwd_cnt: 0,
    };
    assert_eq!(guest_send(v.0, peer_rst, &[]), 0);
    let mut n3 = 99usize;
    assert_eq!(
        unsafe { un_vsock_read_deadline(c3.0, buf.as_mut_ptr(), buf.len(), 0, &mut n3) },
        UN_VSOCK_OK,
        "RST while closing must be clean EOF, not ECONNRESET"
    );
    assert_eq!(n3, 0);
}

#[test]
fn kernel_thread_vsock_send_does_not_invoke_host_raise_cb() {
    unsafe extern "C" fn count_raise(ctx: *mut c_void) {
        let c = unsafe { &*(ctx as *const AtomicUsize) };
        c.fetch_add(1, Ordering::SeqCst);
    }
    let raise_calls = Box::new(AtomicUsize::new(0));
    let ctx = &*raise_calls as *const AtomicUsize as *mut c_void;
    let v = VsockGuard(unsafe { un_vsock_new(1, 0, Some(count_raise), None, ctx) });
    assert_eq!(unsafe { un_vsock_init(v.0, UN_VSOCK_GUEST_CID as u32, 16384 + 44) }, 0);

    // Unknown port REQUEST generates an OP_RST reply on the kernel thread:
    // out_raised must be 1, but raise_cb must NOT be called (no spurious UN_WAKE_HOST).
    let req = Header {
        src_cid: UN_VSOCK_GUEST_CID,
        dst_cid: UN_VSOCK_HOST_CID,
        src_port: 5000,
        dst_port: 6000,
        len: 0,
        type_: UN_VSOCK_TYPE_STREAM,
        op: UN_VSOCK_OP_REQUEST,
        flags: 0,
        buf_alloc: 4096,
        fwd_cnt: 0,
    };
    let (rc, raised) = guest_send_with_raised(v.0, req, &[]);
    assert_eq!(rc, 0);
    assert_eq!(raised, 1);
    assert_eq!(raise_calls.load(Ordering::SeqCst), 0, "un_vsock_send must not invoke raise_cb");
    let (h, _) = guest_recv(v.0).expect("OP_RST reply");
    assert_eq!(h.op, UN_VSOCK_OP_RST);
}

#[test]
fn idle_wait_wakes_on_earlier_host_timer_with_wake_io() {
    struct TimerCtx {
        next_ns: Mutex<u64>,
        fired: AtomicUsize,
        irq_pending: AtomicU32,
    }
    unsafe extern "C" fn next_cb(ctx: *mut c_void) -> u64 {
        let c = unsafe { &*(ctx as *const TimerCtx) };
        *c.next_ns.lock().unwrap()
    }
    unsafe extern "C" fn tick_cb(ctx: *mut c_void, now_ns: u64) -> c_int {
        let c = unsafe { &*(ctx as *const TimerCtx) };
        let mut g = c.next_ns.lock().unwrap();
        if *g != u64::MAX && now_ns >= *g {
            *g = u64::MAX;
            c.fired.fetch_add(1, Ordering::SeqCst);
            c.irq_pending.fetch_or(1u32 << 6, Ordering::Release);
            return 1;
        }
        0
    }

    let st = unsafe { un_wait_new() };
    assert!(!st.is_null());
    let ctx = Box::new(TimerCtx {
        next_ns: Mutex::new(u64::MAX),
        fired: AtomicUsize::new(0),
        irq_pending: AtomicU32::new(0),
    });
    let ctx_ptr = &*ctx as *const TimerCtx as *mut c_void;
    unsafe { un_wait_set_timer_cb(st, Some(next_cb), Some(tick_cb), ctx_ptr) };

    // Build a 10 s monotonic clock subscription in guest memory.
    let mut mem = vec![0u8; 256];
    let sub_off = 0usize;
    let out_off = 64usize;
    let nev_off = 128usize;
    mem[sub_off..sub_off + 8].copy_from_slice(&42u64.to_le_bytes()); // userdata
    mem[sub_off + 8] = 0; // UN_WASI_EVENTTYPE_CLOCK
    mem[sub_off + 16..sub_off + 20].copy_from_slice(&1u32.to_le_bytes()); // MONOTONIC
    mem[sub_off + 24..sub_off + 32].copy_from_slice(&(10_000_000_000u64).to_le_bytes()); // 10 s relative

    let st_addr = st as usize;
    let ctx_addr = ctx_ptr as usize;
    let arm_thread = thread::spawn(move || {
        let st_p = st_addr as *mut UnWaitState;
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut rec = UnWaitRecord::default();
        loop {
            unsafe { un_wait_current(st_p, &mut rec) };
            if rec.id != 0 {
                assert_eq!(unsafe { un_wait_watch(st_p, rec.id) }, 0);
                break;
            }
            assert!(Instant::now() < deadline, "poll_oneoff did not enter wait");
            thread::sleep(Duration::from_millis(2));
        }
        let c = unsafe { &*(ctx_addr as *const TimerCtx) };
        let target = unsafe { un_monotonic_ns() } + 50_000_000; // 50 ms
        *c.next_ns.lock().unwrap() = target;
        unsafe { un_wait_post_timer_update(st_p) };
        rec.id
    });

    let t0 = Instant::now();
    let rc = unsafe {
        un_poll_oneoff(st, mem.as_mut_ptr(), mem.len(), sub_off as u32, out_off as u32, 1, nev_off as u32)
    };
    let elapsed = t0.elapsed();
    let wid = arm_thread.join().unwrap();

    assert_eq!(rc, 0);
    assert!(elapsed < Duration::from_secs(2), "wait did not wake early: {elapsed:?}");
    assert_eq!(ctx.fired.load(Ordering::SeqCst), 1);
    assert_eq!(ctx.irq_pending.load(Ordering::Acquire), 1u32 << 6);

    let mut watched = UnWaitRecord::default();
    assert_eq!(unsafe { un_wait_watched(st, wid, &mut watched) }, 1);
    assert_eq!(watched.cause, UN_WAKE_IO, "timer tick must record UN_WAKE_IO, not UN_WAKE_HOST");

    unsafe { un_wait_free(st) };
}

#[cfg(feature = "test-hooks")]
#[test]
fn inflight_raise_callback_blocks_detach_until_returned() {
    struct Sync {
        mu: Mutex<(bool, bool)>, // (entered, release)
        cv: Condvar,
        raise_calls: AtomicUsize,
        freed: AtomicBool,
    }
    unsafe extern "C" fn hook(ctx: *mut c_void) {
        let s = unsafe { &*(ctx as *const Sync) };
        let mut g = s.mu.lock().unwrap();
        g.0 = true;
        s.cv.notify_all();
        while !g.1 {
            g = s.cv.wait(g).unwrap();
        }
    }
    unsafe extern "C" fn raise_cb(ctx: *mut c_void) {
        let s = unsafe { &*(ctx as *const Sync) };
        assert!(!s.freed.load(Ordering::SeqCst), "raise_cb called after ctx freed!");
        s.raise_calls.fetch_add(1, Ordering::SeqCst);
    }

    let sync = Arc::new(Sync {
        mu: Mutex::new((false, false)),
        cv: Condvar::new(),
        raise_calls: AtomicUsize::new(0),
        freed: AtomicBool::new(false),
    });
    let sync_ptr = Arc::as_ptr(&sync) as *mut c_void;
    let v = unsafe { un_vsock_new(1, 0, Some(raise_cb), None, sync_ptr) };
    assert!(!v.is_null());
    unsafe { un_vsock_test_set_raise_hook(v, Some(hook), sync_ptr) };

    // Thread 1 triggers a raise_cb (connect sends OP_REQUEST) and pauses in hook.
    let v_addr = v as usize;
    let t_connect = thread::spawn(move || {
        let mut c: *mut UnVsockConn = ptr::null_mut();
        unsafe { un_vsock_connect(v_addr as *mut UnVsock, 1022, 1000, &mut c) }
    });

    // Wait until t_connect is inside hook (after vsock->mu unlock, with cb_inflight == 1).
    {
        let mut g = sync.mu.lock().unwrap();
        while !g.0 {
            let (ng, res) = sync.cv.wait_timeout(g, Duration::from_secs(2)).unwrap();
            assert!(!res.timed_out(), "timed out waiting for raise hook");
            g = ng;
        }
    }

    // Thread 2 runs detach + shutdown + release; detach MUST block until hook returns.
    let detached = Arc::new(AtomicBool::new(false));
    let detached_t = Arc::clone(&detached);
    let sync_t = Arc::clone(&sync);
    let t_detach = thread::spawn(move || {
        let vp = v_addr as *mut UnVsock;
        unsafe {
            un_vsock_detach_callbacks(vp);
            detached_t.store(true, Ordering::SeqCst);
            sync_t.freed.store(true, Ordering::SeqCst);
            un_vsock_shutdown(vp);
            un_vsock_release(vp);
        }
    });

    thread::sleep(Duration::from_millis(50));
    assert!(!detached.load(Ordering::SeqCst), "detach must wait for in-flight raise_cb");

    // Release the hook; raise_cb runs safely, then detach finishes.
    {
        let mut g = sync.mu.lock().unwrap();
        g.1 = true;
        sync.cv.notify_all();
    }
    t_detach.join().unwrap();
    assert!(detached.load(Ordering::SeqCst));
    assert_eq!(sync.raise_calls.load(Ordering::SeqCst), 1);
    assert_eq!(t_connect.join().unwrap(), UN_VSOCK_ECONNABORTED);
}

#[test]
fn no_vsock_returns_enodev() {
    let v = unsafe { un_vsock_new(0, 0, None, None, ptr::null_mut()) };
    assert!(!v.is_null());
    assert_eq!(unsafe { un_vsock_init(v, 3, 16384) }, (-19i32) as u32);
    let mut c: *mut UnVsockConn = ptr::null_mut();
    assert_eq!(unsafe { un_vsock_connect(v, 1022, 100, &mut c) }, UN_VSOCK_ENODEV);
    unsafe { un_vsock_release(v) };
}

#[test]
fn real_alpine_vsock_smoke_refuse_and_connect_1022() {
    let distro_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/alpine.erofs");
    assert!(distro_path.exists(), "missing vendor/alpine.erofs; run `mise run n1-fetch`");
    let distro_c = CString::new(distro_path.to_str().unwrap()).unwrap();

    let cfg = UnKernelConfig {
        memory_mib: 512,
        distro_path: distro_c.as_ptr(),
        overlay_path: ptr::null(),
        boot: ptr::null(),
        stack_size: 0,
        headroom: 0,
        cols: 80,
        rows: 24,
        no_vsock: 0,
    };
    let mut err = [0 as c_char; 512];
    let k = unsafe { un_kernel_create(&cfg, err.as_mut_ptr(), err.len()) };
    assert!(
        !k.is_null(),
        "un_kernel_create failed: {}",
        unsafe { CStr::from_ptr(err.as_ptr()) }.to_string_lossy()
    );
    let vsock = unsafe { un_kernel_vsock(k) };
    assert!(!vsock.is_null());

    // Boot Alpine on a dedicated kernel thread (8 MiB stack).
    let k_addr = k as usize;
    let boot_thread = thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            let mut res: UnKernelResult = unsafe { std::mem::zeroed() };
            unsafe { un_kernel_boot(k_addr as *mut UnKernel, &mut res) };
            res
        })
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(30);

    // 1. Connect to port 1022 with retry until kwbox tty serve is listening.
    let conn_1022 = loop {
        assert!(Instant::now() < deadline, "timed out waiting for kwbox on vsock port 1022");
        let mut c: *mut UnVsockConn = ptr::null_mut();
        let rc = unsafe { un_vsock_connect(vsock, 1022, 5000, &mut c) };
        if rc == UN_VSOCK_OK {
            break ConnGuard(c);
        }
        assert_eq!(rc, UN_VSOCK_ECONNREFUSED, "unexpected connect(1022) rc={rc}");
        thread::sleep(Duration::from_millis(100));
    };

    // 2. Now that Alpine's vsock driver is up, unused port 19999 must be refused (OP_RST).
    let mut c_unused: *mut UnVsockConn = ptr::null_mut();
    let rc_unused = unsafe { un_vsock_connect(vsock, 19999, 5000, &mut c_unused) };
    assert_eq!(rc_unused, UN_VSOCK_ECONNREFUSED, "unused port 19999 must return ECONNREFUSED");
    assert!(c_unused.is_null());

    // 3. Cleanly close and release 1022, then stop and free the kernel.
    unsafe { un_vsock_close(conn_1022.0) };
    drop(conn_1022);
    unsafe { un_kernel_request_end(k) };
    let res = boot_thread.join().unwrap();
    assert_eq!(res.kind, UN_END_STOPPED);
    unsafe { un_kernel_free(k) };
}

#[test]
fn equal_deadline_and_fast_path_expired_clock_run_host_timer() {
    struct Ctx {
        next_ns: Mutex<u64>,
        return_fired: AtomicBool,
        ticks: AtomicUsize,
        drains: AtomicUsize,
    }
    unsafe extern "C" fn next_cb(ctx: *mut c_void) -> u64 {
        let c = unsafe { &*(ctx as *const Ctx) };
        *c.next_ns.lock().unwrap()
    }
    unsafe extern "C" fn tick_cb(ctx: *mut c_void, now_ns: u64) -> c_int {
        let c = unsafe { &*(ctx as *const Ctx) };
        let mut g = c.next_ns.lock().unwrap();
        if *g != u64::MAX && now_ns >= *g {
            *g = u64::MAX;
            c.ticks.fetch_add(1, Ordering::SeqCst);
            return if c.return_fired.load(Ordering::SeqCst) { 1 } else { 0 };
        }
        0
    }
    unsafe extern "C" fn drain_cb(ctx: *mut c_void) {
        let c = unsafe { &*(ctx as *const Ctx) };
        c.drains.fetch_add(1, Ordering::SeqCst);
    }

    let st = unsafe { un_wait_new() };
    assert!(!st.is_null());
    let ctx = Box::new(Ctx {
        next_ns: Mutex::new(u64::MAX),
        return_fired: AtomicBool::new(true),
        ticks: AtomicUsize::new(0),
        drains: AtomicUsize::new(0),
    });
    let ctx_ptr = &*ctx as *const Ctx as *mut c_void;
    unsafe {
        un_wait_set_drain_cb(st, Some(drain_cb), ctx_ptr);
        un_wait_set_timer_cb(st, Some(next_cb), Some(tick_cb), ctx_ptr);
    }

    let mut mem = vec![0u8; 256];
    let sub_off = 0usize;
    let out_off = 64usize;
    let nev_off = 128usize;

    // (a) Equal absolute guest/host deadline when tick enqueues a packet (fired=1):
    // tick runs, UN_WAKE_IO recorded, drain folds IRQ, and clock event is still returned.
    let target_a = unsafe { un_monotonic_ns() } + 30_000_000;
    *ctx.next_ns.lock().unwrap() = target_a;
    ctx.return_fired.store(true, Ordering::SeqCst);
    mem[sub_off..sub_off + 8].copy_from_slice(&101u64.to_le_bytes());
    mem[sub_off + 8] = 0; // CLOCK
    mem[sub_off + 16..sub_off + 20].copy_from_slice(&1u32.to_le_bytes()); // MONOTONIC
    mem[sub_off + 24..sub_off + 32].copy_from_slice(&target_a.to_le_bytes());
    mem[sub_off + 40..sub_off + 42].copy_from_slice(&1u16.to_le_bytes()); // ABSTIME

    let st_addr = st as usize;
    let watch_a = thread::spawn(move || {
        let st_p = st_addr as *mut UnWaitState;
        let dl = Instant::now() + Duration::from_secs(2);
        let mut rec = UnWaitRecord::default();
        loop {
            unsafe { un_wait_current(st_p, &mut rec) };
            if rec.id != 0 {
                let _ = unsafe { un_wait_watch(st_p, rec.id) };
                return rec.id;
            }
            if Instant::now() >= dl {
                return 0;
            }
            thread::sleep(Duration::from_millis(1));
        }
    });
    let rc_a = unsafe {
        un_poll_oneoff(st, mem.as_mut_ptr(), mem.len(), sub_off as u32, out_off as u32, 1, nev_off as u32)
    };
    let wid_a = watch_a.join().unwrap();
    assert_eq!(rc_a, 0);
    assert_eq!(ctx.ticks.load(Ordering::SeqCst), 1, "equal deadline must run tick (fired=1)");
    assert!(ctx.drains.load(Ordering::SeqCst) >= 1, "drain_cb must fold IRQ");
    assert_eq!(u32::from_le_bytes(mem[nev_off..nev_off + 4].try_into().unwrap()), 1);
    if wid_a != 0 {
        let mut w = UnWaitRecord::default();
        if unsafe { un_wait_watched(st, wid_a, &mut w) } == 1 {
            assert_eq!(w.cause, UN_WAKE_IO);
        }
    }

    // (b) Equal absolute guest/host deadline when tick does NOT enqueue a packet (fired=0):
    // tick still runs, then falls through to eval_ready -> UN_WAKE_DEADLINE + clock event.
    let target_b = unsafe { un_monotonic_ns() } + 30_000_000;
    *ctx.next_ns.lock().unwrap() = target_b;
    ctx.return_fired.store(false, Ordering::SeqCst);
    mem[sub_off + 24..sub_off + 32].copy_from_slice(&target_b.to_le_bytes());

    let watch_b = thread::spawn(move || {
        let st_p = st_addr as *mut UnWaitState;
        let dl = Instant::now() + Duration::from_secs(2);
        let mut rec = UnWaitRecord::default();
        loop {
            unsafe { un_wait_current(st_p, &mut rec) };
            if rec.id != 0 {
                let _ = unsafe { un_wait_watch(st_p, rec.id) };
                return rec.id;
            }
            if Instant::now() >= dl {
                return 0;
            }
            thread::sleep(Duration::from_millis(1));
        }
    });
    let rc_b = unsafe {
        un_poll_oneoff(st, mem.as_mut_ptr(), mem.len(), sub_off as u32, out_off as u32, 1, nev_off as u32)
    };
    let wid_b = watch_b.join().unwrap();
    assert_eq!(rc_b, 0);
    assert_eq!(ctx.ticks.load(Ordering::SeqCst), 2, "equal deadline must run tick (fired=0)");
    assert_eq!(u32::from_le_bytes(mem[nev_off..nev_off + 4].try_into().unwrap()), 1);
    if wid_b != 0 {
        let mut w = UnWaitRecord::default();
        if unsafe { un_wait_watched(st, wid_b, &mut w) } == 1 {
            assert_eq!(w.cause, UN_WAKE_DEADLINE);
        }
    }

    // (c) Fast path: 0-timeout already-expired clock poll with an already-due host timer:
    // tick runs BEFORE fast-path return and drain_cb folds IRQ.
    let drains_before = ctx.drains.load(Ordering::SeqCst);
    *ctx.next_ns.lock().unwrap() = 1; // already due
    ctx.return_fired.store(true, Ordering::SeqCst);
    mem[sub_off + 24..sub_off + 32].copy_from_slice(&0u64.to_le_bytes()); // 0 ns relative
    mem[sub_off + 40..sub_off + 42].copy_from_slice(&0u16.to_le_bytes()); // relative
    let rc_c = unsafe {
        un_poll_oneoff(st, mem.as_mut_ptr(), mem.len(), sub_off as u32, out_off as u32, 1, nev_off as u32)
    };
    assert_eq!(rc_c, 0);
    assert_eq!(ctx.ticks.load(Ordering::SeqCst), 3, "fast-path expired clock must not starve due host timer");
    assert_eq!(ctx.drains.load(Ordering::SeqCst), drains_before + 1, "fast-path tick must fold IRQ");
    assert_eq!(u32::from_le_bytes(mem[nev_off..nev_off + 4].try_into().unwrap()), 1);

    // (d) Fast path: due timer (fired=1) + long (10 s) guest clock -> returns immediately
    // with 0 events and IRQ folded (does NOT block for 10 s).
    let drains_d = ctx.drains.load(Ordering::SeqCst);
    *ctx.next_ns.lock().unwrap() = 1; // already due
    ctx.return_fired.store(true, Ordering::SeqCst);
    mem[sub_off + 24..sub_off + 32].copy_from_slice(&(10_000_000_000u64).to_le_bytes()); // 10 s relative
    mem[sub_off + 40..sub_off + 42].copy_from_slice(&0u16.to_le_bytes()); // relative
    let t_d = Instant::now();
    let rc_d = unsafe {
        un_poll_oneoff(st, mem.as_mut_ptr(), mem.len(), sub_off as u32, out_off as u32, 1, nev_off as u32)
    };
    assert_eq!(rc_d, 0);
    assert!(t_d.elapsed() < Duration::from_secs(1), "due timer + 10 s clock must return immediately");
    assert_eq!(ctx.ticks.load(Ordering::SeqCst), 4);
    assert_eq!(ctx.drains.load(Ordering::SeqCst), drains_d + 1, "fast-path tick must fold IRQ");
    assert_eq!(u32::from_le_bytes(mem[nev_off..nev_off + 4].try_into().unwrap()), 0);

    unsafe { un_wait_free(st) };
}

#[test]
fn non_firing_host_timer_re_queries_later_timer_in_loop() {
    struct TwoTimers {
        // (deadline_ns, fires_packet)
        timers: Mutex<Vec<(u64, bool)>>,
        ticks: AtomicUsize,
    }
    unsafe extern "C" fn next_cb(ctx: *mut c_void) -> u64 {
        let c = unsafe { &*(ctx as *const TwoTimers) };
        let g = c.timers.lock().unwrap();
        g.iter().map(|(d, _)| *d).min().unwrap_or(u64::MAX)
    }
    unsafe extern "C" fn tick_cb(ctx: *mut c_void, now_ns: u64) -> c_int {
        let c = unsafe { &*(ctx as *const TwoTimers) };
        let mut g = c.timers.lock().unwrap();
        let mut fired = 0;
        g.retain(|(d, f)| {
            if now_ns >= *d {
                c.ticks.fetch_add(1, Ordering::SeqCst);
                if *f {
                    fired = 1;
                }
                false
            } else {
                true
            }
        });
        fired
    }

    let st = unsafe { un_wait_new() };
    assert!(!st.is_null());
    let now = unsafe { un_monotonic_ns() };
    // Timer 1: due in 15 ms, returns 0 (non-firing).
    // Timer 2: due in 65 ms (50 ms later), returns 1 (firing).
    let ctx = Box::new(TwoTimers {
        timers: Mutex::new(vec![(now + 15_000_000, false), (now + 65_000_000, true)]),
        ticks: AtomicUsize::new(0),
    });
    let ctx_ptr = &*ctx as *const TwoTimers as *mut c_void;
    unsafe { un_wait_set_timer_cb(st, Some(next_cb), Some(tick_cb), ctx_ptr) };

    let mut mem = vec![0u8; 256];
    let sub_off = 0usize;
    let out_off = 64usize;
    let nev_off = 128usize;
    mem[sub_off..sub_off + 8].copy_from_slice(&202u64.to_le_bytes());
    mem[sub_off + 8] = 0; // CLOCK
    mem[sub_off + 16..sub_off + 20].copy_from_slice(&1u32.to_le_bytes()); // MONOTONIC
    mem[sub_off + 24..sub_off + 32].copy_from_slice(&(10_000_000_000u64).to_le_bytes()); // 10 s relative

    let st_addr = st as usize;
    let watch_t = thread::spawn(move || {
        let st_p = st_addr as *mut UnWaitState;
        let dl = Instant::now() + Duration::from_secs(2);
        let mut rec = UnWaitRecord::default();
        loop {
            unsafe { un_wait_current(st_p, &mut rec) };
            if rec.id != 0 {
                let _ = unsafe { un_wait_watch(st_p, rec.id) };
                return rec.id;
            }
            if Instant::now() >= dl {
                return 0;
            }
            thread::sleep(Duration::from_millis(1));
        }
    });

    let t0 = Instant::now();
    let rc = unsafe {
        un_poll_oneoff(st, mem.as_mut_ptr(), mem.len(), sub_off as u32, out_off as u32, 1, nev_off as u32)
    };
    let elapsed = t0.elapsed();
    let wid = watch_t.join().unwrap();

    assert_eq!(rc, 0);
    assert!(elapsed < Duration::from_secs(2), "second timer at ~65 ms must wake 10 s poll: {elapsed:?}");
    assert_eq!(ctx.ticks.load(Ordering::SeqCst), 2, "both timers must have been ticked");
    assert_ne!(wid, 0);
    let mut w = UnWaitRecord::default();
    assert_eq!(unsafe { un_wait_watched(st, wid, &mut w) }, 1);
    assert_eq!(w.cause, UN_WAKE_IO);

    unsafe { un_wait_free(st) };
}

#[test]
fn close_with_zero_credit_tx_then_peer_shut_rcv_sends_shutdown_and_times_out() {
    let v = make_vsock(0);
    // Peer advertises 0 buf_alloc so TX queues in host ring and triggers OP_CREDIT_REQUEST.
    let (c, local_port) = connect_pair(v.0, 1022, 0);

    let mut queued = 0usize;
    let rc = unsafe { un_vsock_write_all_deadline(c.0, b"hello".as_ptr(), 5, u64::MAX, &mut queued) };
    assert_eq!(rc, UN_VSOCK_OK);
    assert_eq!(queued, 5);
    let (h_cr, _) = guest_recv(v.0).expect("OP_CREDIT_REQUEST on zero credit");
    assert_eq!(h_cr.op, UN_VSOCK_OP_CREDIT_REQUEST);

    // Host calls close while TX is still queued -> defers OP_SHUTDOWN (close_wanted = 1).
    unsafe { un_vsock_close(c.0) };
    assert!(guest_recv(v.0).is_none(), "OP_SHUTDOWN must wait while zero-credit TX is queued");
    assert_eq!(unsafe { un_vsock_stats(v.0).open }, 1);

    // Guest sends SHUT_RCV only -> host discards TX, sends OP_SHUTDOWN(3), and arms 8 s close deadline.
    let shut_rcv = Header {
        src_cid: UN_VSOCK_GUEST_CID,
        dst_cid: UN_VSOCK_HOST_CID,
        src_port: 1022,
        dst_port: local_port,
        len: 0,
        type_: UN_VSOCK_TYPE_STREAM,
        op: UN_VSOCK_OP_SHUTDOWN,
        flags: UN_VSOCK_SHUT_RCV,
        buf_alloc: 0,
        fwd_cnt: 0,
    };
    let (send_rc, raised) = guest_send_with_raised(v.0, shut_rcv, &[]);
    assert_eq!(send_rc, 0);
    assert_eq!(raised, 1);
    let (h_sh, _) = guest_recv(v.0).expect("OP_SHUTDOWN(3) after peer SHUT_RCV");
    assert_eq!(h_sh.op, UN_VSOCK_OP_SHUTDOWN);
    assert_eq!(h_sh.flags, UN_VSOCK_SHUT_RCV | UN_VSOCK_SHUT_SEND);

    // Silent peer: tick at the armed close deadline -> OP_RST and conn removed from table.
    let close_dl = unsafe { un_vsock_next_timer_ns(v.0) };
    assert_ne!(close_dl, u64::MAX, "close deadline must be armed");
    assert_eq!(unsafe { un_vsock_tick(v.0, close_dl) }, 1);
    let (h_rst, _) = guest_recv(v.0).expect("OP_RST after close timeout");
    assert_eq!(h_rst.op, UN_VSOCK_OP_RST);
    assert_eq!(unsafe { un_vsock_stats(v.0).open }, 0, "conn must be removed from table");
}
