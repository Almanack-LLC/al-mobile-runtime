//! Task 4.1 follow-up: standalone SerialDevice host protocol tests (design D8),
//! matching `node-project/node_modules/unkernel/dist/_chunks/core.mjs`.

use std::{
    ffi::c_void,
    slice,
    sync::Mutex,
};
use unkernel_native::ffi::*;

const EV_RX: u32 = 256;
const EV_TX_LOW: u32 = 512;
const EV_SIGNALS: u32 = 2048;
const EV_HANGUP: u32 = 4096;
const EV_BREAK: u32 = 65536;

const STATUS_ATTACHED: u32 = 16;
const STATUS_TX_EMPTY: u32 = 32;

const MSG_INIT: i32 = 0;
const MSG_WANTED: i32 = 1;
const MSG_OPEN: i32 = 2;
const MSG_CLOSE: i32 = 3;
const MSG_CONFIG: i32 = 4;
const MSG_SIGNALS: i32 = 5;
const MSG_WRITE: i32 = 6;
const MSG_CONSUMED: i32 = 7;

#[derive(Debug, Clone, PartialEq, Eq)]
struct RecordedMsg {
    op: i32,
    port: u32,
    generation: u32,
    baud: u32,
    cfg: u32,
    signals: u32,
    ports: u32,
    data: Vec<u8>,
    len: usize,
}

struct Harness {
    raises: Mutex<u32>,
    msgs: Mutex<Vec<RecordedMsg>>,
}

impl Harness {
    fn new() -> Box<Self> {
        Box::new(Self { raises: Mutex::new(0), msgs: Mutex::new(Vec::new()) })
    }
    fn raises(&self) -> u32 {
        *self.raises.lock().unwrap()
    }
    fn take_msgs(&self) -> Vec<RecordedMsg> {
        std::mem::take(&mut *self.msgs.lock().unwrap())
    }
}

unsafe extern "C" fn on_raise(ctx: *mut c_void) {
    let h = unsafe { &*(ctx as *const Harness) };
    *h.raises.lock().unwrap() += 1;
}

unsafe extern "C" fn on_send(ctx: *mut c_void, msg: *const UnSerialMsg) {
    let h = unsafe { &*(ctx as *const Harness) };
    let m = unsafe { &*msg };
    let data = if !m.data.is_null() && m.len > 0 {
        unsafe { slice::from_raw_parts(m.data, m.len) }.to_vec()
    } else {
        Vec::new()
    };
    h.msgs.lock().unwrap().push(RecordedMsg {
        op: m.op,
        port: m.port,
        generation: m.generation,
        baud: m.baud,
        cfg: m.cfg,
        signals: m.signals,
        ports: m.ports,
        data,
        len: m.len,
    });
}

struct Serial {
    raw: *mut UnSerial,
    h: Box<Harness>,
}

impl Serial {
    fn new(nports: u32) -> Self {
        let h = Harness::new();
        let ctx = (&*h as *const Harness) as *mut c_void;
        let raw = unsafe { un_serial_new(nports, Some(on_raise), ctx, Some(on_send), ctx) };
        assert!(!raw.is_null());
        Self { raw, h }
    }
}

impl Drop for Serial {
    fn drop(&mut self) {
        unsafe { un_serial_free(self.raw) };
    }
}

#[test]
fn port_count_clamps_to_four_and_zero_disables() {
    let disabled = Serial::new(0);
    assert_eq!(unsafe { un_serial_init(disabled.raw) }, -19);
    assert!(disabled.h.take_msgs().is_empty());

    let clamped = Serial::new(9);
    assert_eq!(unsafe { un_serial_init(clamped.raw) }, 4);
    let msgs = clamped.h.take_msgs();
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0].op, MSG_INIT);
    assert_eq!(msgs[0].ports, 4);
    // Port 4 is out of range after clamping to 4.
    assert_eq!(unsafe { un_serial_open(clamped.raw, 4) }, -19);
}

#[test]
fn open_wanted_rate_limit_and_outbound_messages() {
    let s = Serial::new(2);
    assert_eq!(unsafe { un_serial_init(s.raw) }, 2);
    s.h.take_msgs();

    // Opening detached port sends one wanted message, then rate-limits within 1 s.
    assert_eq!(unsafe { un_serial_open(s.raw, 0) }, -19);
    assert_eq!(unsafe { un_serial_open(s.raw, 0) }, -19);
    let msgs = s.h.take_msgs();
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0].op, MSG_WANTED);
    assert_eq!(msgs[0].port, 0);

    // Attach, open -> gen 1; config, signals (& 7), close.
    unsafe { un_serial_host_attached(s.raw, 0, 1) };
    assert_eq!(unsafe { un_serial_open(s.raw, 0) }, 0);
    unsafe {
        un_serial_config(s.raw, 0, 115200, 0x08);
        un_serial_set_signals(s.raw, 0, 0xff); // masked to & 7
        un_serial_close(s.raw, 0);
        un_serial_close(s.raw, 0); // second close sends nothing
    }
    let msgs = s.h.take_msgs();
    assert_eq!(msgs.len(), 4);
    assert_eq!((msgs[0].op, msgs[0].port, msgs[0].generation), (MSG_OPEN, 0, 1));
    assert_eq!((msgs[1].op, msgs[1].baud, msgs[1].cfg), (MSG_CONFIG, 115200, 0x08));
    assert_eq!((msgs[2].op, msgs[2].signals), (MSG_SIGNALS, 7));
    assert_eq!((msgs[3].op, msgs[3].port), (MSG_CLOSE, 0));
}

#[test]
fn rx_gen_gating_events_256_and_consumed_message() {
    let s = Serial::new(1);
    unsafe { un_serial_host_attached(s.raw, 0, 1) };

    // RX on closed port is dropped.
    assert_eq!(unsafe { un_serial_host_rx(s.raw, 0, 1, b"nope".as_ptr(), 4) }, 0);
    assert_eq!(s.h.raises(), 0);

    assert_eq!(unsafe { un_serial_open(s.raw, 0) }, 0); // gen 1
    s.h.take_msgs();

    // Wrong gen is dropped.
    assert_eq!(unsafe { un_serial_host_rx(s.raw, 0, 99, b"bad".as_ptr(), 3) }, 0);
    assert_eq!(s.h.raises(), 0);

    // Matching gen queues RX, sets event 256, raises IRQ.
    assert_eq!(unsafe { un_serial_host_rx(s.raw, 0, 1, b"hello".as_ptr(), 5) }, 1);
    assert_eq!(s.h.raises(), 1);
    let st = unsafe { un_serial_status(s.raw, 0) };
    assert_eq!(st, STATUS_ATTACHED | STATUS_TX_EMPTY | EV_RX);
    // Reading status clears events.
    assert_eq!(unsafe { un_serial_status(s.raw, 0) }, STATUS_ATTACHED | STATUS_TX_EMPTY);

    // Kernel reads RX -> outbound CONSUMED message.
    let mut mem = vec![0u8; 64];
    let n = unsafe { un_serial_read(s.raw, mem.as_mut_ptr(), mem.len(), 0, 0, 16) };
    assert_eq!(n, 5);
    assert_eq!(&mem[..5], b"hello");
    let msgs = s.h.take_msgs();
    assert_eq!(msgs.len(), 1);
    assert_eq!((msgs[0].op, msgs[0].port, msgs[0].len), (MSG_CONSUMED, 0, 5));

    // Close and reopen -> gen 2; stale gen 1 RX is dropped.
    unsafe { un_serial_close(s.raw, 0) };
    assert_eq!(unsafe { un_serial_open(s.raw, 0) }, 0); // gen 2
    assert_eq!(unsafe { un_serial_host_rx(s.raw, 0, 1, b"stale".as_ptr(), 5) }, 0);
    assert_eq!(s.h.raises(), 1);
}

#[test]
fn tx_window_short_write_drains_to_event_512() {
    let s = Serial::new(1);
    unsafe { un_serial_host_attached(s.raw, 0, 1) };
    assert_eq!(unsafe { un_serial_open(s.raw, 0) }, 0); // gen 1
    s.h.take_msgs();

    // Write 5000 bytes into 4096-byte TX window -> short write of 4096 bytes.
    let mut mem = vec![b'X'; 5000];
    let n = unsafe { un_serial_write(s.raw, mem.as_mut_ptr(), mem.len(), 0, 0, 5000) };
    assert_eq!(n, 4096);
    assert_eq!(unsafe { un_serial_status(s.raw, 0) }, STATUS_ATTACHED); // TX not empty
    let msgs = s.h.take_msgs();
    assert_eq!(msgs.len(), 1);
    assert_eq!((msgs[0].op, msgs[0].len), (MSG_WRITE, 4096));

    // Stale gen written ignored; partial written leaving 3000 (> 2048) does not fire 512.
    unsafe { un_serial_host_written(s.raw, 0, 99, 4096) };
    unsafe { un_serial_host_written(s.raw, 0, 1, 1096) };
    assert_eq!(s.h.raises(), 0);
    assert_eq!(unsafe { un_serial_status(s.raw, 0) }, STATUS_ATTACHED);

    // Draining another 1000 brings tx_out to 2000 (<= 2048) -> fires 512 and raises!
    unsafe { un_serial_host_written(s.raw, 0, 1, 1000) };
    assert_eq!(s.h.raises(), 1);
    assert_eq!(unsafe { un_serial_status(s.raw, 0) }, STATUS_ATTACHED | EV_TX_LOW);
}

#[test]
fn levels_change_and_hangup_protocol() {
    let s = Serial::new(1);
    unsafe { un_serial_host_attached(s.raw, 0, 1) };
    assert_eq!(unsafe { un_serial_open(s.raw, 0) }, 0); // gen 1

    // Levels change -> EV_SIGNALS (2048) + raise; same levels -> no raise.
    unsafe { un_serial_host_levels(s.raw, 0, 0x3) };
    assert_eq!(s.h.raises(), 1);
    assert_eq!(unsafe { un_serial_status(s.raw, 0) }, 0x3 | STATUS_ATTACHED | STATUS_TX_EMPTY | EV_SIGNALS);
    unsafe { un_serial_host_levels(s.raw, 0, 0x3) };
    assert_eq!(s.h.raises(), 1);

    // Detaching only flips STATUS_ATTACHED; does NOT hang up an open port.
    unsafe { un_serial_host_attached(s.raw, 0, 0) };
    assert_eq!(unsafe { un_serial_status(s.raw, 0) }, 0x3 | STATUS_TX_EMPTY);

    // Queue RX + trigger tx_short, then send EV_HANGUP (4096) | EV_BREAK.
    assert_eq!(unsafe { un_serial_host_rx(s.raw, 0, 1, b"abc".as_ptr(), 3) }, 1);
    let mut mem = vec![b'Y'; 5000];
    assert_eq!(unsafe { un_serial_write(s.raw, mem.as_mut_ptr(), mem.len(), 0, 0, 5000) }, 4096);
    let _ = unsafe { un_serial_status(s.raw, 0) }; // clear EV_RX

    let raises_before = s.h.raises();
    unsafe { un_serial_host_event(s.raw, 0, 1, EV_HANGUP | EV_BREAK) };
    assert_eq!(s.h.raises(), raises_before + 1);
    let st = unsafe { un_serial_status(s.raw, 0) };
    // Hangup sets tx_empty, clears tx_short -> EV_TX_LOW (512), sets EV_HANGUP | EV_BREAK.
    assert_eq!(st, 0x3 | STATUS_TX_EMPTY | EV_TX_LOW | EV_HANGUP | EV_BREAK);

    // Hangup dropped queued RX, rejects further RX, and writes on hung port pass through.
    assert_eq!(unsafe { un_serial_read(s.raw, mem.as_mut_ptr(), mem.len(), 0, 0, 16) }, 0);
    assert_eq!(unsafe { un_serial_host_rx(s.raw, 0, 1, b"after".as_ptr(), 5) }, 0);
    assert_eq!(unsafe { un_serial_write(s.raw, mem.as_mut_ptr(), mem.len(), 0, 0, 10) }, 10);
}

#[test]
fn buf_bounds_and_memory64_addresses() {
    let s = Serial::new(1);
    unsafe { un_serial_host_attached(s.raw, 0, 1) };
    assert_eq!(unsafe { un_serial_open(s.raw, 0) }, 0); // gen 1
    s.h.take_msgs();

    let mut mem = vec![b'Z'; 64];

    // Write straddling end of memory, at end, above 4 GiB, and near u64::MAX:
    // all return 0, send nothing, and do NOT set tx_short (even when len > TX_WINDOW).
    assert_eq!(unsafe { un_serial_write(s.raw, mem.as_mut_ptr(), mem.len(), 0, 60, 8) }, 0);
    assert_eq!(unsafe { un_serial_write(s.raw, mem.as_mut_ptr(), mem.len(), 0, 64, 1) }, 0);
    assert_eq!(unsafe { un_serial_write(s.raw, mem.as_mut_ptr(), mem.len(), 0, (1u64 << 33) + 4, 5000) }, 0);
    assert_eq!(unsafe { un_serial_write(s.raw, mem.as_mut_ptr(), mem.len(), 0, u64::MAX - 2, 4) }, 0);
    assert!(s.h.take_msgs().is_empty());
    // Because tx_short was not poisoned, host_written must not fire EV_TX_LOW (512).
    unsafe { un_serial_host_written(s.raw, 0, 1, 1) };
    assert_eq!(s.h.raises(), 0);
    assert_eq!(unsafe { un_serial_status(s.raw, 0) }, STATUS_ATTACHED | STATUS_TX_EMPTY);

    // Valid write right up to the end of memory succeeds.
    assert_eq!(unsafe { un_serial_write(s.raw, mem.as_mut_ptr(), mem.len(), 0, 60, 4) }, 4);
    let msgs = s.h.take_msgs();
    assert_eq!(msgs.len(), 1);
    assert_eq!((msgs[0].op, msgs[0].len, msgs[0].data.as_slice()), (MSG_WRITE, 4, b"ZZZZ".as_slice()));

    // Queue 4 RX bytes, then attempt out-of-range reads (straddling end, above 4 GiB, near u64::MAX):
    // none may consume the RX queue or emit CONSUMED.
    assert_eq!(unsafe { un_serial_host_rx(s.raw, 0, 1, b"abcd".as_ptr(), 4) }, 1);
    assert_eq!(unsafe { un_serial_read(s.raw, mem.as_mut_ptr(), mem.len(), 0, 62, 4) }, 0);
    assert_eq!(unsafe { un_serial_read(s.raw, mem.as_mut_ptr(), mem.len(), 0, 1u64 << 33, 4) }, 0);
    assert_eq!(unsafe { un_serial_read(s.raw, mem.as_mut_ptr(), mem.len(), 0, u64::MAX - 1, 4) }, 0);
    assert!(s.h.take_msgs().is_empty());

    // Valid read right up to the end of memory receives all 4 bytes intact.
    assert_eq!(unsafe { un_serial_read(s.raw, mem.as_mut_ptr(), mem.len(), 0, 60, 4) }, 4);
    assert_eq!(&mem[60..64], b"abcd");
    let msgs = s.h.take_msgs();
    assert_eq!(msgs.len(), 1);
    assert_eq!((msgs[0].op, msgs[0].len), (MSG_CONSUMED, 4));
}
