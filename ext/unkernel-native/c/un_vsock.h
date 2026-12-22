/* Virtio-vsock device and host stream transport (design D2, D3, D5, D8, task 4.3).
 *
 * Pure C (no Rust frames on kernel fibers). Only the kernel thread touches
 * guest memory (un_vsock_send copies out of guest memory; un_vsock_recv copies
 * into guest memory).
 *
 * Refcounted lifetime: UnKernel holds one ref on UnVsock; every UnVsockConn
 * retains one ref on UnVsock until the connection's own refcount hits zero.
 * un_vsock_detach_callbacks() waits for all in-flight raise/timer callbacks to
 * finish before UnKernel/UnWaitState are freed. */
#ifndef UN_VSOCK_H
#define UN_VSOCK_H

#include <stddef.h>
#include <stdint.h>

enum {
    UN_VSOCK_HOST_CID = 2,
    UN_VSOCK_GUEST_CID = 3,
    UN_VSOCK_HEADER_SIZE = 44,
    UN_VSOCK_TYPE_STREAM = 1,

    UN_VSOCK_OP_REQUEST = 1,
    UN_VSOCK_OP_RESPONSE = 2,
    UN_VSOCK_OP_RST = 3,
    UN_VSOCK_OP_SHUTDOWN = 4,
    UN_VSOCK_OP_RW = 5,
    UN_VSOCK_OP_CREDIT_UPDATE = 6,
    UN_VSOCK_OP_CREDIT_REQUEST = 7,

    UN_VSOCK_SHUT_RCV = 1,
    UN_VSOCK_SHUT_SEND = 2,

    UN_VSOCK_FIRST_HOST_PORT = 49152u,
    UN_VSOCK_BUFFER_SIZE = 262144u,
    UN_VSOCK_DEFAULT_MAX_PAYLOAD = 16384u,
    UN_VSOCK_MAX_PAYLOAD_CAP = 65536u,
};

enum {
    UN_VSOCK_OK = 0,
    UN_VSOCK_EIO = -5,
    UN_VSOCK_ENODEV = -19,
    UN_VSOCK_EINVAL = -22,
    UN_VSOCK_EPIPE = -32,
    UN_VSOCK_ECONNABORTED = -103,
    UN_VSOCK_ECONNRESET = -104,
    UN_VSOCK_ETIMEDOUT = -110,
    UN_VSOCK_ECONNREFUSED = -111,
};

typedef struct UnVsock UnVsock;
typedef struct UnVsockConn UnVsockConn;

typedef void (*un_vsock_cb_fn)(void* ctx);

typedef struct UnVsockStats {
    uint64_t from_guest;
    uint64_t from_guest_bytes;
    uint64_t to_guest;
    uint64_t to_guest_bytes;
    uint64_t open;
    uint64_t connected;
    uint64_t refused;
    uint64_t resets;
    uint64_t violations;
} UnVsockStats;

/* Creates a refcounted UnVsock (initial refcnt = 1).
 * buffer_size == 0 uses UN_VSOCK_BUFFER_SIZE (256 KiB).
 * raise_cb is called outside vsock->mu when a packet is enqueued to the guest;
 * timer_cb is called outside vsock->mu when a connection arms a credit-retry
 * or close timer so an idle kernel can recompute its sleep deadline. */
UnVsock* un_vsock_new(
    int enabled,
    uint32_t buffer_size,
    un_vsock_cb_fn raise_cb,
    un_vsock_cb_fn timer_cb,
    void* cb_ctx
);

void un_vsock_retain(UnVsock* v);
void un_vsock_release(UnVsock* v);

/* Clears raise_cb/timer_cb and waits until all in-flight callbacks return.
 * Must be called before freeing cb_ctx (e.g. UnKernel). Idempotent. */
void un_vsock_detach_callbacks(UnVsock* v);

/* Idempotent shutdown: marks vsock down, drains and frees to_guest packets,
 * cancels all timers, aborts all active connections with ECONNABORTED, and
 * wakes all waiters. */
void un_vsock_shutdown(UnVsock* v);

int un_vsock_is_enabled(UnVsock* v);
int un_vsock_is_down(UnVsock* v);
UnVsockStats un_vsock_stats(UnVsock* v);

/* Per-vsock default-user cache for kwtty (0 = unsettled, 1 = "user", 2 = ""). */
int un_vsock_default_user_get(UnVsock* v);
/* Transitions 0 -> new_state; returns 1 if this call performed the 0 -> new_state
 * transition, 0 if already settled. */
int un_vsock_default_user_settle(UnVsock* v, int new_state);

/* Idle-kernel timer integration (called outside wait->mu).
 * un_vsock_next_timer_ns returns the earliest monotonic deadline (ns) across
 * active connections, or UINT64_MAX if none.
 * un_vsock_tick fires expired credit-retry / close-timeout timers without
 * calling raise_cb; returns 1 if any packet was enqueued to to_guest, else 0. */
uint64_t un_vsock_next_timer_ns(UnVsock* v);
int un_vsock_tick(UnVsock* v, uint64_t now_ns);

/* Sleeps on vsock->cv until deadline_ns or un_vsock_shutdown.
 * Returns UN_VSOCK_ECONNABORTED if down, else UN_VSOCK_OK. */
int un_vsock_wait_retry(UnVsock* v, uint64_t deadline_ns);

/* ---- The 5 kernel imports (kernel thread only) ------------------------- */

uint32_t un_vsock_init(UnVsock* v, uint32_t guest_cid, uint32_t rx_max);
uint32_t un_vsock_send(
    UnVsock* v,
    const uint8_t* mem,
    size_t mem_size,
    uint64_t hdr_addr,
    uint64_t data_addr,
    uint32_t len,
    int* out_raised
);
uint32_t un_vsock_rx_len(UnVsock* v);
/* Pops the head packet; returns 0 on success (*out_len = full wire length, or
 * 0 if queue empty), or -14 (-EFAULT) if buf_addr != 0 is out of guest memory
 * bounds (packet is consumed and nothing is written to mem). */
int un_vsock_recv(
    UnVsock* v,
    uint8_t* mem,
    size_t mem_size,
    uint64_t buf_addr,
    uint32_t max,
    uint32_t* out_len
);
uint32_t un_vsock_keep(UnVsock* v, uint32_t guest_port, uint32_t host_port);

/* ---- Host-side stream connection API (thread-safe) --------------------- */

/* Connects to guest `remote_port` with timeout_ms (< 0: forever, 0: default
 * 10000 ms, > 0: bounded ms). On success writes a refcounted conn to *out_conn
 * and returns UN_VSOCK_OK. */
int un_vsock_connect(
    UnVsock* v,
    uint32_t remote_port,
    int timeout_ms,
    UnVsockConn** out_conn
);

/* Writes all `len` bytes to the connection's TX ring by `deadline_ns`
 * (UINT64_MAX = forever, 0 = non-blocking). Always sets *out_queued (if
 * non-NULL) to the number of bytes accepted into TX before returning. */
int un_vsock_write_all_deadline(
    UnVsockConn* c,
    const uint8_t* data,
    size_t len,
    uint64_t deadline_ns,
    size_t* out_queued
);

/* Reads up to `cap` bytes by `deadline_ns` (UINT64_MAX = forever, 0 =
 * non-blocking). On UN_VSOCK_OK: *out_n > 0 means bytes read; *out_n == 0
 * means clean EOF (peer SHUT_SEND). On timeout returns UN_VSOCK_ETIMEDOUT. */
int un_vsock_read_deadline(
    UnVsockConn* c,
    uint8_t* buf,
    size_t cap,
    uint64_t deadline_ns,
    size_t* out_n
);

/* Graceful close: flushes TX if peer hasn't shut rcv, sends OP_SHUTDOWN(3),
 * arms 8 s close timeout. Does not release the caller's ref. */
void un_vsock_close(UnVsockConn* c);

/* Immediate reset: sends OP_RST, removes from table, wakes all waiters.
 * Does not release the caller's ref. */
void un_vsock_reset(UnVsockConn* c);

/* Releases the caller's reference on `c` (and transitively on `UnVsock`). */
void un_vsock_conn_release(UnVsockConn* c);

/* Introspection for tests. */
uint32_t un_vsock_conn_local_port(const UnVsockConn* c);
uint32_t un_vsock_conn_remote_port(const UnVsockConn* c);

#ifdef UN_APP_TEST_HOOKS
/* Test-only hook invoked inside vsock_notify after unlocking vsock->mu and
 * incrementing cb_inflight, before calling raise_cb. */
void un_vsock_test_set_raise_hook(UnVsock* v, void (*hook)(void* ctx), void* ctx);
#endif

#endif
