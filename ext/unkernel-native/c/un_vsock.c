/* Virtio-vsock device and host stream transport (design D2, D3, D5, D8, task 4.3).
 * Ported from pinned core.mjs: VsockDevice (L3595-3752), Connection$1 (L3764-4080),
 * and VsockHost (L4158-4310). */
#include "un_vsock.h"

#include <errno.h>
#include <pthread.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#include "un_wait.h"

#define NS_PER_MS 1000000ULL
#define NS_PER_SEC 1000000000ULL
#define CREDIT_RETRY_NS (500ULL * NS_PER_MS)
#define CLOSE_TIMEOUT_NS (8000ULL * NS_PER_MS)
#define DEFAULT_CONNECT_TIMEOUT_MS 10000
#define MAX_HOST_PORT 4294967294u

enum {
    CONN_CONNECTING = 0,
    CONN_ESTABLISHED = 1,
    CONN_CLOSING = 2,
    CONN_CLOSED = 3,
};

typedef struct UnVsockPkt {
    struct UnVsockPkt* next;
    uint32_t len; /* total wire length: 44 + payload */
    uint8_t data[];
} UnVsockPkt;

typedef struct {
    uint64_t src_cid;
    uint64_t dst_cid;
    uint32_t src_port;
    uint32_t dst_port;
    uint32_t len;
    uint16_t type;
    uint16_t op;
    uint32_t flags;
    uint32_t buf_alloc;
    uint32_t fwd_cnt;
} VsockHeader;

struct UnVsockConn {
    UnVsock* vsock;
    UnVsockConn* next;
    int in_table;
    uint32_t refcnt;
    pthread_cond_t cv;

    uint32_t local_port;
    uint32_t remote_port;
    int state;
    int err;

    int peer_shut_send;
    int peer_shut_rcv;
    int host_shut_sent;
    int close_wanted;

    uint32_t tx_cnt;
    uint32_t peer_buf_alloc;
    uint32_t peer_fwd_cnt;

    uint32_t rx_cnt;
    uint32_t fwd_cnt;
    uint32_t sent_fwd;

    uint8_t* tx_buf;
    size_t tx_cap;
    size_t tx_head;
    size_t tx_len;

    uint8_t* rx_buf;
    size_t rx_cap;
    size_t rx_head;
    size_t rx_len;

    uint64_t credit_retry_at_ns;
    uint64_t close_deadline_ns;
};

struct UnVsock {
    pthread_mutex_t mu;
    pthread_cond_t cv;
    pthread_cond_t detach_cv;

    uint32_t refcnt;
    int enabled;
    int probed;
    int down;

    uint32_t guest_cid;
    uint32_t max_payload;
    uint32_t buffer_size;
    uint32_t next_port;
    int default_user_state;

    un_vsock_cb_fn raise_cb;
    un_vsock_cb_fn timer_cb;
    void* cb_ctx;
    int cb_inflight;
    int cb_detached;

    UnVsockPkt* to_guest_head;
    UnVsockPkt* to_guest_tail;
    UnVsockConn* conns;
    UnVsockStats stats;

#ifdef UN_APP_TEST_HOOKS
    void (*test_raise_hook)(void* ctx);
    void* test_raise_hook_ctx;
#endif
};

/* ---- little-endian helpers -------------------------------------------- */

static uint16_t rd_u16(const uint8_t* p) {
    return (uint16_t)p[0] | ((uint16_t)p[1] << 8);
}

static uint32_t rd_u32(const uint8_t* p) {
    return (uint32_t)p[0]
        | ((uint32_t)p[1] << 8)
        | ((uint32_t)p[2] << 16)
        | ((uint32_t)p[3] << 24);
}

static uint64_t rd_u64(const uint8_t* p) {
    return (uint64_t)rd_u32(p) | ((uint64_t)rd_u32(p + 4) << 32);
}

static void wr_u16(uint8_t* p, uint16_t v) {
    p[0] = (uint8_t)(v & 0xffu);
    p[1] = (uint8_t)((v >> 8) & 0xffu);
}

static void wr_u32(uint8_t* p, uint32_t v) {
    p[0] = (uint8_t)(v & 0xffu);
    p[1] = (uint8_t)((v >> 8) & 0xffu);
    p[2] = (uint8_t)((v >> 16) & 0xffu);
    p[3] = (uint8_t)((v >> 24) & 0xffu);
}

static void wr_u64(uint8_t* p, uint64_t v) {
    wr_u32(p, (uint32_t)(v & 0xffffffffULL));
    wr_u32(p + 4, (uint32_t)(v >> 32));
}

static void decode_header(const uint8_t* p, VsockHeader* h) {
    h->src_cid = rd_u64(p + 0);
    h->dst_cid = rd_u64(p + 8);
    h->src_port = rd_u32(p + 16);
    h->dst_port = rd_u32(p + 20);
    h->len = rd_u32(p + 24);
    h->type = rd_u16(p + 28);
    h->op = rd_u16(p + 30);
    h->flags = rd_u32(p + 32);
    h->buf_alloc = rd_u32(p + 36);
    h->fwd_cnt = rd_u32(p + 40);
}

static UnVsockPkt* encode_packet(const VsockHeader* h, const uint8_t* payload, uint32_t len) {
    UnVsockPkt* pkt = malloc(sizeof *pkt + UN_VSOCK_HEADER_SIZE + len);
    if (pkt == NULL) return NULL;
    pkt->next = NULL;
    pkt->len = UN_VSOCK_HEADER_SIZE + len;
    wr_u64(pkt->data + 0, h->src_cid);
    wr_u64(pkt->data + 8, h->dst_cid);
    wr_u32(pkt->data + 16, h->src_port);
    wr_u32(pkt->data + 20, h->dst_port);
    wr_u32(pkt->data + 24, len);
    wr_u16(pkt->data + 28, h->type);
    wr_u16(pkt->data + 30, h->op);
    wr_u32(pkt->data + 32, h->flags);
    wr_u32(pkt->data + 36, h->buf_alloc);
    wr_u32(pkt->data + 40, h->fwd_cnt);
    if (len > 0 && payload != NULL) {
        memcpy(pkt->data + UN_VSOCK_HEADER_SIZE, payload, len);
    }
    return pkt;
}

static int cond_init_mono(pthread_cond_t* cv) {
    pthread_condattr_t attr;
    if (pthread_condattr_init(&attr) != 0) return -1;
#if !defined(__APPLE__)
    pthread_condattr_setclock(&attr, CLOCK_MONOTONIC);
#endif
    int rc = pthread_cond_init(cv, &attr);
    pthread_condattr_destroy(&attr);
    return rc == 0 ? 0 : -1;
}

static void cond_timedwait_mono(pthread_cond_t* cv, pthread_mutex_t* mu, uint64_t deadline_ns) {
    if (deadline_ns == UINT64_MAX) {
        pthread_cond_wait(cv, mu);
        return;
    }
    uint64_t now = un_monotonic_ns();
    if (now >= deadline_ns) return;
    uint64_t rem_ns = deadline_ns - now;
    const uint64_t MAX_SLICE = 3600ULL * NS_PER_SEC;
    if (rem_ns > MAX_SLICE) rem_ns = MAX_SLICE;
#if defined(__APPLE__)
    struct timespec rel;
    rel.tv_sec = (time_t)(rem_ns / NS_PER_SEC);
    rel.tv_nsec = (long)(rem_ns % NS_PER_SEC);
    (void)pthread_cond_timedwait_relative_np(cv, mu, &rel);
#else
    uint64_t target = (UINT64_MAX - now < rem_ns) ? UINT64_MAX : now + rem_ns;
    struct timespec abs_ts;
    abs_ts.tv_sec = (time_t)(target / NS_PER_SEC);
    abs_ts.tv_nsec = (long)(target % NS_PER_SEC);
    (void)pthread_cond_timedwait(cv, mu, &abs_ts);
#endif
}

/* ---- ring buffer helpers ---------------------------------------------- */

static size_t ring_write(uint8_t* buf, size_t cap, size_t head, size_t* len, const uint8_t* src, size_t n) {
    size_t avail = cap - *len;
    if (n > avail) n = avail;
    if (n == 0) return 0;
    size_t tail = (head + *len) % cap;
    size_t first = cap - tail;
    if (first > n) first = n;
    memcpy(buf + tail, src, first);
    if (n > first) {
        memcpy(buf, src + first, n - first);
    }
    *len += n;
    return n;
}

static size_t ring_read(const uint8_t* buf, size_t cap, size_t* head, size_t* len, uint8_t* dst, size_t n) {
    if (n > *len) n = *len;
    if (n == 0) return 0;
    size_t first = cap - *head;
    if (first > n) first = n;
    memcpy(dst, buf + *head, first);
    if (n > first) {
        memcpy(dst + first, buf, n - first);
    }
    *head = (*head + n) % cap;
    *len -= n;
    return n;
}

/* ---- refcounting & callbacks ------------------------------------------ */

static void vsock_destroy(UnVsock* v) {
    UnVsockPkt* p = v->to_guest_head;
    while (p != NULL) {
        UnVsockPkt* next = p->next;
        free(p);
        p = next;
    }
    pthread_cond_destroy(&v->detach_cv);
    pthread_cond_destroy(&v->cv);
    pthread_mutex_destroy(&v->mu);
    free(v);
}

void un_vsock_retain(UnVsock* v) {
    if (v == NULL) return;
    pthread_mutex_lock(&v->mu);
    v->refcnt++;
    pthread_mutex_unlock(&v->mu);
}

void un_vsock_release(UnVsock* v) {
    if (v == NULL) return;
    pthread_mutex_lock(&v->mu);
    uint32_t left = --v->refcnt;
    pthread_mutex_unlock(&v->mu);
    if (left == 0) {
        vsock_destroy(v);
    }
}

static void conn_destroy(UnVsockConn* c) {
    UnVsock* v = c->vsock;
    pthread_cond_destroy(&c->cv);
    free(c->tx_buf);
    free(c->rx_buf);
    free(c);
    un_vsock_release(v);
}

/* Caller holds v->mu; returns 1 if conn should be destroyed after unlocking. */
static int conn_unref_locked(UnVsockConn* c) {
    return (--c->refcnt == 0);
}

/* Calls raise_cb and/or timer_cb outside v->mu with in-flight accounting so
 * un_vsock_detach_callbacks() waits for all in-flight invocations to finish. */
static void vsock_notify(UnVsock* v, int do_raise, int do_timer) {
    if (!do_raise && !do_timer) return;
    pthread_mutex_lock(&v->mu);
    if (v->cb_detached) {
        pthread_mutex_unlock(&v->mu);
        return;
    }
    un_vsock_cb_fn rcb = do_raise ? v->raise_cb : NULL;
    un_vsock_cb_fn tcb = do_timer ? v->timer_cb : NULL;
    void* ctx = v->cb_ctx;
#ifdef UN_APP_TEST_HOOKS
    void (*rhook)(void*) = (do_raise && rcb != NULL) ? v->test_raise_hook : NULL;
    void* rhook_ctx = v->test_raise_hook_ctx;
#endif
    if (rcb == NULL && tcb == NULL) {
        pthread_mutex_unlock(&v->mu);
        return;
    }
    v->cb_inflight++;
    pthread_mutex_unlock(&v->mu);

#ifdef UN_APP_TEST_HOOKS
    if (rhook != NULL) rhook(rhook_ctx);
#endif
    if (rcb != NULL) rcb(ctx);
    if (tcb != NULL) tcb(ctx);

    pthread_mutex_lock(&v->mu);
    v->cb_inflight--;
    if (v->cb_detached && v->cb_inflight == 0) {
        pthread_cond_broadcast(&v->detach_cv);
    }
    pthread_mutex_unlock(&v->mu);
}

void un_vsock_detach_callbacks(UnVsock* v) {
    if (v == NULL) return;
    pthread_mutex_lock(&v->mu);
    v->cb_detached = 1;
    v->raise_cb = NULL;
    v->timer_cb = NULL;
    v->cb_ctx = NULL;
    while (v->cb_inflight > 0) {
        pthread_cond_wait(&v->detach_cv, &v->mu);
    }
    pthread_mutex_unlock(&v->mu);
}

/* ---- packet queue & header helpers (caller holds v->mu) --------------- */

static int enqueue_pkt_locked(UnVsock* v, UnVsockPkt* pkt) {
    if (pkt == NULL || v->down || !v->enabled) {
        free(pkt);
        return 0;
    }
    pkt->next = NULL;
    if (v->to_guest_tail != NULL) {
        v->to_guest_tail->next = pkt;
    } else {
        v->to_guest_head = pkt;
    }
    v->to_guest_tail = pkt;
    return 1;
}

static VsockHeader conn_header_locked(const UnVsockConn* c, uint16_t op, uint32_t flags) {
    VsockHeader h;
    memset(&h, 0, sizeof h);
    h.src_cid = UN_VSOCK_HOST_CID;
    h.dst_cid = c->vsock->guest_cid;
    h.src_port = c->local_port;
    h.dst_port = c->remote_port;
    h.type = UN_VSOCK_TYPE_STREAM;
    h.op = op;
    h.flags = flags;
    h.buf_alloc = c->vsock->buffer_size;
    h.fwd_cnt = c->fwd_cnt;
    return h;
}

static int send_ctrl_locked(UnVsockConn* c, uint16_t op, uint32_t flags) {
    VsockHeader h = conn_header_locked(c, op, flags);
    if (op == UN_VSOCK_OP_CREDIT_UPDATE || op == UN_VSOCK_OP_REQUEST || op == UN_VSOCK_OP_RESPONSE) {
        c->sent_fwd = c->fwd_cnt;
    }
    return enqueue_pkt_locked(c->vsock, encode_packet(&h, NULL, 0));
}

static int refuse_header_locked(UnVsock* v, const VsockHeader* in) {
    if (in->op == UN_VSOCK_OP_RST) return 0;
    VsockHeader h;
    memset(&h, 0, sizeof h);
    h.src_cid = UN_VSOCK_HOST_CID;
    h.dst_cid = in->src_cid;
    h.src_port = in->dst_port;
    h.dst_port = in->src_port;
    h.type = in->type;
    h.op = UN_VSOCK_OP_RST;
    return enqueue_pkt_locked(v, encode_packet(&h, NULL, 0));
}

static UnVsockConn* find_conn_locked(UnVsock* v, uint32_t local_port, uint32_t remote_port) {
    for (UnVsockConn* c = v->conns; c != NULL; c = c->next) {
        if (c->local_port == local_port && c->remote_port == remote_port) {
            return c;
        }
    }
    return NULL;
}

/* Removes `c` from v->conns (if present) and drops the table's ref.
 * Returns 1 if `c` should be destroyed after unlocking. */
static int remove_conn_locked(UnVsock* v, UnVsockConn* c) {
    if (!c->in_table) return 0;
    UnVsockConn** pp = &v->conns;
    while (*pp != NULL) {
        if (*pp == c) {
            *pp = c->next;
            c->next = NULL;
            c->in_table = 0;
            if (v->stats.open > 0) v->stats.open--;
            return conn_unref_locked(c);
        }
        pp = &(*pp)->next;
    }
    c->in_table = 0;
    return 0;
}

/* Completes a deferred host close once TX is drained or peer shut rcv. */
static void maybe_finish_close_locked(UnVsockConn* c, uint64_t now_ns, int* raised, int* timer_armed) {
    if (c->close_wanted && !c->host_shut_sent && (c->tx_len == 0 || c->peer_shut_rcv)) {
        c->host_shut_sent = 1;
        c->state = CONN_CLOSING;
        if (send_ctrl_locked(c, UN_VSOCK_OP_SHUTDOWN, UN_VSOCK_SHUT_RCV | UN_VSOCK_SHUT_SEND)) {
            *raised = 1;
        }
        c->close_deadline_ns = now_ns + CLOSE_TIMEOUT_NS;
        *timer_armed = 1;
    }
}

/* Drains TX ring into to_guest packets while peer credit permits.
 * Sets *raised and *timer_armed when applicable. */
static void flush_tx_locked(UnVsockConn* c, uint64_t now_ns, int* raised, int* timer_armed) {
    UnVsock* v = c->vsock;
    if (c->state != CONN_ESTABLISHED && c->state != CONN_CLOSING) return;
    if (c->peer_shut_rcv) {
        c->tx_len = 0;
        c->tx_head = 0;
        c->credit_retry_at_ns = 0;
        maybe_finish_close_locked(c, now_ns, raised, timer_armed);
        return;
    }

    while (c->tx_len > 0) {
        uint32_t in_flight = (uint32_t)(c->tx_cnt - c->peer_fwd_cnt);
        int64_t credit = (int64_t)c->peer_buf_alloc - (int64_t)in_flight;
        if (credit <= 0) {
            if (c->credit_retry_at_ns == 0) {
                if (send_ctrl_locked(c, UN_VSOCK_OP_CREDIT_REQUEST, 0)) {
                    *raised = 1;
                }
                c->credit_retry_at_ns = now_ns + CREDIT_RETRY_NS;
                *timer_armed = 1;
            }
            return;
        }
        size_t chunk = c->tx_len;
        if (chunk > (size_t)credit) chunk = (size_t)credit;
        if (chunk > v->max_payload) chunk = v->max_payload;
        if (chunk == 0) return;

        VsockHeader h = conn_header_locked(c, UN_VSOCK_OP_RW, 0);
        c->sent_fwd = c->fwd_cnt;
        UnVsockPkt* pkt = encode_packet(&h, NULL, (uint32_t)chunk);
        if (pkt == NULL) return;
        ring_read(c->tx_buf, c->tx_cap, &c->tx_head, &c->tx_len, pkt->data + UN_VSOCK_HEADER_SIZE, chunk);
        c->tx_cnt += (uint32_t)chunk;
        c->credit_retry_at_ns = 0;
        if (enqueue_pkt_locked(v, pkt)) {
            *raised = 1;
        }
        pthread_cond_broadcast(&c->cv);
    }

    c->credit_retry_at_ns = 0;
    maybe_finish_close_locked(c, now_ns, raised, timer_armed);
}

/* Transitions conn to CLOSED, optionally sending OP_RST, removes from table,
 * wakes all waiters. Returns 1 if conn should be destroyed after unlocking. */
static int close_conn_locked(UnVsockConn* c, int err, int send_rst, int* raised) {
    UnVsock* v = c->vsock;
    if (c->state == CONN_CLOSED) return 0;
    c->state = CONN_CLOSED;
    if (c->err == 0 && err != 0) c->err = err;
    c->credit_retry_at_ns = 0;
    c->close_deadline_ns = 0;
    c->tx_len = 0;
    c->tx_head = 0;
    if (send_rst) {
        v->stats.resets++;
        if (send_ctrl_locked(c, UN_VSOCK_OP_RST, 0)) {
            *raised = 1;
        }
    }
    pthread_cond_broadcast(&c->cv);
    return remove_conn_locked(v, c);
}

/* ---- lifecycle -------------------------------------------------------- */

UnVsock* un_vsock_new(
    int enabled,
    uint32_t buffer_size,
    un_vsock_cb_fn raise_cb,
    un_vsock_cb_fn timer_cb,
    void* cb_ctx
) {
    UnVsock* v = calloc(1, sizeof *v);
    if (v == NULL) return NULL;
    if (pthread_mutex_init(&v->mu, NULL) != 0) {
        free(v);
        return NULL;
    }
    if (cond_init_mono(&v->cv) != 0) {
        pthread_mutex_destroy(&v->mu);
        free(v);
        return NULL;
    }
    if (cond_init_mono(&v->detach_cv) != 0) {
        pthread_cond_destroy(&v->cv);
        pthread_mutex_destroy(&v->mu);
        free(v);
        return NULL;
    }
    v->refcnt = 1;
    v->enabled = enabled ? 1 : 0;
    v->guest_cid = UN_VSOCK_GUEST_CID;
    v->max_payload = UN_VSOCK_DEFAULT_MAX_PAYLOAD;
    if (buffer_size == 0) buffer_size = UN_VSOCK_BUFFER_SIZE;
    if (buffer_size < 4096u) buffer_size = 4096u;
    if (buffer_size > 2147483647u) buffer_size = 2147483647u;
    v->buffer_size = buffer_size;
    v->next_port = UN_VSOCK_FIRST_HOST_PORT;
    v->raise_cb = raise_cb;
    v->timer_cb = timer_cb;
    v->cb_ctx = cb_ctx;
    return v;
}

void un_vsock_shutdown(UnVsock* v) {
    if (v == NULL) return;
    UnVsockConn* to_destroy_head = NULL;
    pthread_mutex_lock(&v->mu);
    v->down = 1;

    /* Drain and free all queued host->guest packets. */
    UnVsockPkt* p = v->to_guest_head;
    v->to_guest_head = NULL;
    v->to_guest_tail = NULL;

    /* Abort every active connection and drop the table's ref. */
    while (v->conns != NULL) {
        UnVsockConn* c = v->conns;
        v->conns = c->next;
        c->next = NULL;
        c->in_table = 0;
        c->credit_retry_at_ns = 0;
        c->close_deadline_ns = 0;
        c->tx_len = 0;
        c->tx_head = 0;
        if (c->state != CONN_CLOSED) {
            c->state = CONN_CLOSED;
            if (c->err == 0) c->err = UN_VSOCK_ECONNABORTED;
        }
        pthread_cond_broadcast(&c->cv);
        if (conn_unref_locked(c)) {
            c->next = to_destroy_head;
            to_destroy_head = c;
        }
    }
    v->stats.open = 0;
    pthread_cond_broadcast(&v->cv);
    pthread_mutex_unlock(&v->mu);

    while (p != NULL) {
        UnVsockPkt* next = p->next;
        free(p);
        p = next;
    }
    while (to_destroy_head != NULL) {
        UnVsockConn* next = to_destroy_head->next;
        conn_destroy(to_destroy_head);
        to_destroy_head = next;
    }
}

int un_vsock_is_enabled(UnVsock* v) {
    if (v == NULL) return 0;
    pthread_mutex_lock(&v->mu);
    int e = v->enabled;
    pthread_mutex_unlock(&v->mu);
    return e;
}

int un_vsock_is_down(UnVsock* v) {
    if (v == NULL) return 1;
    pthread_mutex_lock(&v->mu);
    int d = v->down;
    pthread_mutex_unlock(&v->mu);
    return d;
}

UnVsockStats un_vsock_stats(UnVsock* v) {
    UnVsockStats s;
    memset(&s, 0, sizeof s);
    if (v == NULL) return s;
    pthread_mutex_lock(&v->mu);
    s = v->stats;
    pthread_mutex_unlock(&v->mu);
    return s;
}

int un_vsock_default_user_get(UnVsock* v) {
    if (v == NULL) return 0;
    pthread_mutex_lock(&v->mu);
    int st = v->default_user_state;
    pthread_mutex_unlock(&v->mu);
    return st;
}

int un_vsock_default_user_settle(UnVsock* v, int new_state) {
    if (v == NULL) return 0;
    pthread_mutex_lock(&v->mu);
    int changed = 0;
    if (v->default_user_state == 0) {
        v->default_user_state = new_state;
        changed = 1;
    }
    pthread_mutex_unlock(&v->mu);
    return changed;
}

uint64_t un_vsock_next_timer_ns(UnVsock* v) {
    if (v == NULL) return UINT64_MAX;
    pthread_mutex_lock(&v->mu);
    if (v->down || !v->enabled) {
        pthread_mutex_unlock(&v->mu);
        return UINT64_MAX;
    }
    uint64_t earliest = UINT64_MAX;
    for (UnVsockConn* c = v->conns; c != NULL; c = c->next) {
        if (c->credit_retry_at_ns != 0 && c->credit_retry_at_ns < earliest) {
            earliest = c->credit_retry_at_ns;
        }
        if (c->close_deadline_ns != 0 && c->close_deadline_ns < earliest) {
            earliest = c->close_deadline_ns;
        }
    }
    pthread_mutex_unlock(&v->mu);
    return earliest;
}

int un_vsock_tick(UnVsock* v, uint64_t now_ns) {
    if (v == NULL) return 0;
    int enqueued = 0;
    UnVsockConn* to_destroy_head = NULL;

    pthread_mutex_lock(&v->mu);
    if (!v->down && v->enabled) {
        UnVsockConn* c = v->conns;
        while (c != NULL) {
            UnVsockConn* next = c->next;
            if (c->close_deadline_ns != 0 && now_ns >= c->close_deadline_ns) {
                int raised = 0;
                if (close_conn_locked(c, UN_VSOCK_ETIMEDOUT, 1, &raised)) {
                    c->next = to_destroy_head;
                    to_destroy_head = c;
                }
                if (raised) enqueued = 1;
                c = next;
                continue;
            }
            if (c->credit_retry_at_ns != 0 && now_ns >= c->credit_retry_at_ns) {
                if (c->tx_len > 0 && !c->peer_shut_rcv
                    && (c->state == CONN_ESTABLISHED || c->state == CONN_CLOSING)) {
                    if (send_ctrl_locked(c, UN_VSOCK_OP_CREDIT_REQUEST, 0)) {
                        enqueued = 1;
                    }
                    c->credit_retry_at_ns = now_ns + CREDIT_RETRY_NS;
                } else {
                    c->credit_retry_at_ns = 0;
                }
            }
            c = next;
        }
    }
    pthread_mutex_unlock(&v->mu);

    while (to_destroy_head != NULL) {
        UnVsockConn* next = to_destroy_head->next;
        conn_destroy(to_destroy_head);
        to_destroy_head = next;
    }
    return enqueued;
}

int un_vsock_wait_retry(UnVsock* v, uint64_t deadline_ns) {
    if (v == NULL) return UN_VSOCK_EINVAL;
    pthread_mutex_lock(&v->mu);
    while (!v->down) {
        if (un_monotonic_ns() >= deadline_ns) break;
        cond_timedwait_mono(&v->cv, &v->mu, deadline_ns);
    }
    int rc = v->down ? UN_VSOCK_ECONNABORTED : UN_VSOCK_OK;
    pthread_mutex_unlock(&v->mu);
    return rc;
}

/* ---- 5 kernel imports (kernel thread only) ---------------------------- */

uint32_t un_vsock_init(UnVsock* v, uint32_t guest_cid, uint32_t rx_max) {
    if (v == NULL) return (uint32_t)-19;
    pthread_mutex_lock(&v->mu);
    if (!v->enabled) {
        pthread_mutex_unlock(&v->mu);
        return (uint32_t)-19;
    }
    v->probed = 1;
    v->guest_cid = guest_cid;
    if (rx_max > UN_VSOCK_HEADER_SIZE) {
        uint32_t cap = rx_max - UN_VSOCK_HEADER_SIZE;
        v->max_payload = cap < UN_VSOCK_MAX_PAYLOAD_CAP ? cap : UN_VSOCK_MAX_PAYLOAD_CAP;
    }
    pthread_mutex_unlock(&v->mu);
    return 0;
}

static int range_ok(size_t mem_size, uint64_t addr, uint64_t len) {
    return addr <= (uint64_t)mem_size && len <= (uint64_t)mem_size - addr;
}

uint32_t un_vsock_send(
    UnVsock* v,
    const uint8_t* mem,
    size_t mem_size,
    uint64_t hdr_addr,
    uint64_t data_addr,
    uint32_t len,
    int* out_raised
) {
    if (out_raised != NULL) *out_raised = 0;
    if (v == NULL) return (uint32_t)-19;
    if (mem == NULL) return (uint32_t)-14;
    if (!range_ok(mem_size, hdr_addr, UN_VSOCK_HEADER_SIZE)) return (uint32_t)-14;
    if (len > 0 && !range_ok(mem_size, data_addr, len)) return (uint32_t)-14;

    /* Copy header and payload out of guest memory on the kernel thread (D5). */
    VsockHeader h;
    decode_header(mem + hdr_addr, &h);
    const uint8_t* payload = len > 0 ? (mem + data_addr) : NULL;

    int raised = 0;
    int timer_armed = 0;
    UnVsockConn* destroy_conn = NULL;

    pthread_mutex_lock(&v->mu);
    if (!v->enabled) {
        pthread_mutex_unlock(&v->mu);
        return (uint32_t)-19;
    }
    if (v->down) {
        pthread_mutex_unlock(&v->mu);
        return 0;
    }

    v->stats.from_guest++;
    v->stats.from_guest_bytes += UN_VSOCK_HEADER_SIZE + (uint64_t)len;

    if (h.dst_cid != UN_VSOCK_HOST_CID || h.len != len) {
        v->stats.violations++;
        pthread_mutex_unlock(&v->mu);
        return 0;
    }
    if (h.type != UN_VSOCK_TYPE_STREAM) {
        v->stats.violations++;
        if (refuse_header_locked(v, &h)) raised = 1;
        pthread_mutex_unlock(&v->mu);
        if (out_raised != NULL) *out_raised = raised;
        return 0;
    }

    UnVsockConn* c = find_conn_locked(v, h.dst_port, h.src_port);
    if (c == NULL) {
        /* No host listeners in N1: refuse any unknown packet except OP_RST. */
        if (h.op == UN_VSOCK_OP_REQUEST) v->stats.refused++;
        if (refuse_header_locked(v, &h)) raised = 1;
        pthread_mutex_unlock(&v->mu);
        if (out_raised != NULL) *out_raised = raised;
        return 0;
    }

    uint64_t now_ns = un_monotonic_ns();
    if (h.op == UN_VSOCK_OP_REQUEST) {
        /* Duplicate REQUEST on existing conn -> RST (core.mjs:4277). */
        if (close_conn_locked(c, UN_VSOCK_ECONNRESET, 1, &raised)) {
            destroy_conn = c;
        }
    } else if (h.op == UN_VSOCK_OP_RST) {
        /* Match core.mjs:3898-3902: RST while closing or after both peer SHUT_SEND
         * and host SHUT_SEND is a clean end (err = 0), not ECONNRESET. */
        int err;
        if (c->state == CONN_CONNECTING) {
            err = UN_VSOCK_ECONNREFUSED;
            v->stats.refused++;
        } else if (c->state == CONN_CLOSING || (c->peer_shut_send && c->host_shut_sent)) {
            err = 0;
        } else {
            err = UN_VSOCK_ECONNRESET;
        }
        if (close_conn_locked(c, err, 0, &raised)) {
            destroy_conn = c;
        }
    } else if (c->state == CONN_CONNECTING) {
        if (h.op == UN_VSOCK_OP_RESPONSE) {
            c->peer_buf_alloc = h.buf_alloc;
            c->peer_fwd_cnt = h.fwd_cnt;
            c->state = CONN_ESTABLISHED;
            v->stats.connected++;
            pthread_cond_broadcast(&c->cv);
        } else {
            v->stats.violations++;
            if (close_conn_locked(c, UN_VSOCK_ECONNRESET, 1, &raised)) {
                destroy_conn = c;
            }
        }
    } else if (c->state == CONN_ESTABLISHED || c->state == CONN_CLOSING) {
        /* Update peer credit fields on every valid established packet. */
        c->peer_buf_alloc = h.buf_alloc;
        c->peer_fwd_cnt = h.fwd_cnt;

        switch (h.op) {
        case UN_VSOCK_OP_RW:
            if (len > 0) {
                if (c->rx_len + (size_t)len > c->rx_cap) {
                    /* Protocol violation: peer exceeded advertised buf_alloc (core.mjs:3912). */
                    v->stats.violations++;
                    if (close_conn_locked(c, UN_VSOCK_ECONNRESET, 1, &raised)) {
                        destroy_conn = c;
                    }
                    break;
                }
                ring_write(c->rx_buf, c->rx_cap, c->rx_head, &c->rx_len, payload, len);
                c->rx_cnt += len;
                pthread_cond_broadcast(&c->cv);
            }
            flush_tx_locked(c, now_ns, &raised, &timer_armed);
            break;

        case UN_VSOCK_OP_CREDIT_UPDATE:
            flush_tx_locked(c, now_ns, &raised, &timer_armed);
            break;

        case UN_VSOCK_OP_CREDIT_REQUEST:
            if (send_ctrl_locked(c, UN_VSOCK_OP_CREDIT_UPDATE, 0)) {
                raised = 1;
            }
            flush_tx_locked(c, now_ns, &raised, &timer_armed);
            break;

        case UN_VSOCK_OP_SHUTDOWN:
            if (h.flags & UN_VSOCK_SHUT_SEND) {
                c->peer_shut_send = 1;
            }
            if (h.flags & UN_VSOCK_SHUT_RCV) {
                c->peer_shut_rcv = 1;
                c->tx_len = 0;
                c->tx_head = 0;
                c->credit_retry_at_ns = 0;
            }
            pthread_cond_broadcast(&c->cv);
            /* Match core.mjs:3892: reset only when peer shut both directions. */
            if (c->peer_shut_send && c->peer_shut_rcv) {
                if (close_conn_locked(c, 0, 1, &raised)) {
                    destroy_conn = c;
                }
            } else if (c->peer_shut_rcv) {
                maybe_finish_close_locked(c, now_ns, &raised, &timer_armed);
            }
            break;

        default:
            v->stats.violations++;
            if (close_conn_locked(c, UN_VSOCK_ECONNRESET, 1, &raised)) {
                destroy_conn = c;
            }
            break;
        }
    }

    pthread_mutex_unlock(&v->mu);

    if (destroy_conn != NULL) {
        conn_destroy(destroy_conn);
    }
    /* Kernel thread: do NOT call raise_cb (un_kernel_raise -> un_wait_post_wakeup)
     * or timer_cb; un_imports.c ORs UN_IRQ_VSOCK into irq_pending directly and
     * folds it before returning to the guest, avoiding spurious UN_WAKE_HOST. */
    (void)timer_armed;
    if (out_raised != NULL) *out_raised = raised;
    return 0;
}

uint32_t un_vsock_rx_len(UnVsock* v) {
    if (v == NULL) return 0;
    pthread_mutex_lock(&v->mu);
    uint32_t n = (v->enabled && v->to_guest_head != NULL) ? v->to_guest_head->len : 0;
    pthread_mutex_unlock(&v->mu);
    return n;
}

int un_vsock_recv(
    UnVsock* v,
    uint8_t* mem,
    size_t mem_size,
    uint64_t buf_addr,
    uint32_t max,
    uint32_t* out_len
) {
    if (out_len != NULL) *out_len = 0;
    if (v == NULL) return 0;

    pthread_mutex_lock(&v->mu);
    if (!v->enabled || v->to_guest_head == NULL) {
        pthread_mutex_unlock(&v->mu);
        return 0;
    }
    UnVsockPkt* pkt = v->to_guest_head;
    v->to_guest_head = pkt->next;
    if (v->to_guest_head == NULL) {
        v->to_guest_tail = NULL;
    }
    uint32_t pkt_len = pkt->len;
    if (buf_addr != 0) {
        v->stats.to_guest++;
        v->stats.to_guest_bytes += pkt_len;
    }
    pthread_mutex_unlock(&v->mu);

    if (buf_addr != 0) {
        uint32_t n = max < pkt_len ? max : pkt_len;
        if (mem == NULL || !range_ok(mem_size, buf_addr, n)) {
            free(pkt);
            return -14;
        }
        if (n > 0) {
            memcpy(mem + buf_addr, pkt->data, n);
        }
    }
    free(pkt);
    if (out_len != NULL) *out_len = pkt_len;
    return 0;
}

uint32_t un_vsock_keep(UnVsock* v, uint32_t guest_port, uint32_t host_port) {
    (void)v;
    (void)guest_port;
    (void)host_port;
    return 0;
}

/* ---- host-side stream API --------------------------------------------- */

static uint32_t alloc_port_locked(UnVsock* v, uint32_t remote_port) {
    uint32_t p = v->next_port;
    for (uint32_t tries = 0; tries < 65536u; tries++) {
        if (find_conn_locked(v, p, remote_port) == NULL) {
            v->next_port = (p >= MAX_HOST_PORT) ? UN_VSOCK_FIRST_HOST_PORT : p + 1;
            return p;
        }
        p = (p >= MAX_HOST_PORT) ? UN_VSOCK_FIRST_HOST_PORT : p + 1;
    }
    return 0;
}

int un_vsock_connect(
    UnVsock* v,
    uint32_t remote_port,
    int timeout_ms,
    UnVsockConn** out_conn
) {
    if (out_conn != NULL) *out_conn = NULL;
    if (v == NULL || out_conn == NULL || remote_port == 0xffffffffu) {
        return UN_VSOCK_EINVAL;
    }

    uint64_t deadline_ns = UINT64_MAX;
    if (timeout_ms >= 0) {
        uint64_t ms = (timeout_ms == 0) ? (uint64_t)DEFAULT_CONNECT_TIMEOUT_MS : (uint64_t)timeout_ms;
        uint64_t now = un_monotonic_ns();
        uint64_t add = ms * NS_PER_MS;
        deadline_ns = (UINT64_MAX - now < add) ? UINT64_MAX : now + add;
    }

    pthread_mutex_lock(&v->mu);
    if (!v->enabled) {
        pthread_mutex_unlock(&v->mu);
        return UN_VSOCK_ENODEV;
    }
    if (v->down) {
        pthread_mutex_unlock(&v->mu);
        return UN_VSOCK_ECONNABORTED;
    }

    uint32_t local = alloc_port_locked(v, remote_port);
    if (local == 0) {
        pthread_mutex_unlock(&v->mu);
        return UN_VSOCK_EIO;
    }

    size_t bcap = v->buffer_size;
    UnVsockConn* c = calloc(1, sizeof *c);
    if (c == NULL) {
        pthread_mutex_unlock(&v->mu);
        return UN_VSOCK_EIO;
    }
    c->tx_buf = malloc(bcap);
    c->rx_buf = malloc(bcap);
    if (c->tx_buf == NULL || c->rx_buf == NULL || cond_init_mono(&c->cv) != 0) {
        free(c->tx_buf);
        free(c->rx_buf);
        free(c);
        pthread_mutex_unlock(&v->mu);
        return UN_VSOCK_EIO;
    }

    v->refcnt++; /* conn holds 1 ref on vsock */
    c->vsock = v;
    c->local_port = local;
    c->remote_port = remote_port;
    c->state = CONN_CONNECTING;
    c->tx_cap = bcap;
    c->rx_cap = bcap;
    c->refcnt = 2; /* 1 for table, 1 for caller */
    c->in_table = 1;
    c->next = v->conns;
    v->conns = c;
    v->stats.open++;

    int raised = send_ctrl_locked(c, UN_VSOCK_OP_REQUEST, 0);
    pthread_mutex_unlock(&v->mu);

    vsock_notify(v, raised, 0);

    /* Wait for OP_RESPONSE, OP_RST, shutdown, or timeout. */
    int rc = UN_VSOCK_OK;
    int destroy = 0;
    raised = 0;

    pthread_mutex_lock(&v->mu);
    while (c->state == CONN_CONNECTING && !v->down) {
        if (deadline_ns != UINT64_MAX && un_monotonic_ns() >= deadline_ns) {
            break;
        }
        cond_timedwait_mono(&c->cv, &v->mu, deadline_ns);
    }

    if (c->state == CONN_ESTABLISHED) {
        rc = UN_VSOCK_OK;
    } else if (c->state == CONN_CONNECTING) {
        rc = v->down ? UN_VSOCK_ECONNABORTED : UN_VSOCK_ETIMEDOUT;
        (void)close_conn_locked(c, rc, !v->down, &raised);
        destroy = conn_unref_locked(c);
    } else {
        rc = (c->err != 0) ? c->err : (v->down ? UN_VSOCK_ECONNABORTED : UN_VSOCK_ECONNRESET);
        destroy = conn_unref_locked(c);
    }
    pthread_mutex_unlock(&v->mu);

    if (raised) vsock_notify(v, 1, 0);
    if (destroy) conn_destroy(c);
    if (rc == UN_VSOCK_OK) {
        *out_conn = c;
    }
    return rc;
}

int un_vsock_write_all_deadline(
    UnVsockConn* c,
    const uint8_t* data,
    size_t len,
    uint64_t deadline_ns,
    size_t* out_queued
) {
    if (out_queued != NULL) *out_queued = 0;
    if (c == NULL || (len > 0 && data == NULL)) return UN_VSOCK_EINVAL;
    if (len == 0) return UN_VSOCK_OK;

    UnVsock* v = c->vsock;
    size_t off = 0;
    int rc = UN_VSOCK_OK;

    pthread_mutex_lock(&v->mu);
    while (off < len) {
        if (v->down) {
            rc = UN_VSOCK_ECONNABORTED;
            break;
        }
        if (c->state == CONN_CLOSED) {
            rc = (c->err != 0) ? c->err : UN_VSOCK_EPIPE;
            break;
        }
        if (c->state == CONN_CLOSING || c->close_wanted || c->peer_shut_rcv) {
            rc = UN_VSOCK_EPIPE;
            break;
        }

        size_t n = ring_write(c->tx_buf, c->tx_cap, c->tx_head, &c->tx_len, data + off, len - off);
        if (n > 0) {
            off += n;
            if (out_queued != NULL) *out_queued = off;
            int raised = 0, timer_armed = 0;
            flush_tx_locked(c, un_monotonic_ns(), &raised, &timer_armed);
            if (raised || timer_armed) {
                pthread_mutex_unlock(&v->mu);
                vsock_notify(v, raised, timer_armed);
                pthread_mutex_lock(&v->mu);
            }
            continue;
        }

        /* TX ring is full: check deadline or wait for peer credit. */
        uint64_t now = un_monotonic_ns();
        if (deadline_ns == 0 || (deadline_ns != UINT64_MAX && now >= deadline_ns)) {
            rc = UN_VSOCK_ETIMEDOUT;
            break;
        }

        /* If a credit retry is due, send it now. */
        if (c->credit_retry_at_ns != 0 && now >= c->credit_retry_at_ns) {
            int raised = send_ctrl_locked(c, UN_VSOCK_OP_CREDIT_REQUEST, 0);
            c->credit_retry_at_ns = now + CREDIT_RETRY_NS;
            pthread_mutex_unlock(&v->mu);
            vsock_notify(v, raised, 1);
            pthread_mutex_lock(&v->mu);
            continue;
        }

        uint64_t wait_until = deadline_ns;
        if (c->credit_retry_at_ns != 0 && c->credit_retry_at_ns < wait_until) {
            wait_until = c->credit_retry_at_ns;
        }
        cond_timedwait_mono(&c->cv, &v->mu, wait_until);
    }
    pthread_mutex_unlock(&v->mu);

    if (out_queued != NULL) *out_queued = off;
    return rc;
}

int un_vsock_read_deadline(
    UnVsockConn* c,
    uint8_t* buf,
    size_t cap,
    uint64_t deadline_ns,
    size_t* out_n
) {
    if (out_n != NULL) *out_n = 0;
    if (c == NULL || (cap > 0 && buf == NULL)) return UN_VSOCK_EINVAL;
    if (cap == 0) return UN_VSOCK_OK;

    UnVsock* v = c->vsock;
    int rc = UN_VSOCK_OK;
    int raised = 0;

    pthread_mutex_lock(&v->mu);
    for (;;) {
        if (c->rx_len > 0) {
            size_t n = ring_read(c->rx_buf, c->rx_cap, &c->rx_head, &c->rx_len, buf, cap);
            c->fwd_cnt += (uint32_t)n;
            /* Credit replenishment (core.mjs:3972): when unadvertised window
             * drops below half of bufferSize and fwd_cnt moved, send update. */
            uint32_t used = (uint32_t)(c->rx_cnt - c->sent_fwd);
            uint32_t rem = (used < v->buffer_size) ? (v->buffer_size - used) : 0;
            if (rem < v->buffer_size / 2u && c->fwd_cnt != c->sent_fwd
                && c->state == CONN_ESTABLISHED && !v->down) {
                if (send_ctrl_locked(c, UN_VSOCK_OP_CREDIT_UPDATE, 0)) {
                    raised = 1;
                }
            }
            if (out_n != NULL) *out_n = n;
            rc = UN_VSOCK_OK;
            break;
        }
        if (c->peer_shut_send) {
            if (out_n != NULL) *out_n = 0;
            rc = UN_VSOCK_OK;
            break;
        }
        if (c->state == CONN_CLOSED) {
            if (c->err != 0) {
                rc = c->err;
            } else {
                if (out_n != NULL) *out_n = 0;
                rc = UN_VSOCK_OK;
            }
            break;
        }
        if (v->down) {
            rc = UN_VSOCK_ECONNABORTED;
            break;
        }
        if (deadline_ns == 0 || (deadline_ns != UINT64_MAX && un_monotonic_ns() >= deadline_ns)) {
            rc = UN_VSOCK_ETIMEDOUT;
            break;
        }
        cond_timedwait_mono(&c->cv, &v->mu, deadline_ns);
    }
    pthread_mutex_unlock(&v->mu);

    if (raised) vsock_notify(v, 1, 0);
    return rc;
}

void un_vsock_close(UnVsockConn* c) {
    if (c == NULL) return;
    UnVsock* v = c->vsock;
    int raised = 0;
    int timer_armed = 0;
    int destroy = 0;

    pthread_mutex_lock(&v->mu);
    if (c->state == CONN_CONNECTING) {
        destroy = close_conn_locked(c, 0, !v->down, &raised);
    } else if (c->state == CONN_ESTABLISHED) {
        c->close_wanted = 1;
        if (c->peer_shut_rcv || c->tx_len == 0) {
            c->host_shut_sent = 1;
            c->state = CONN_CLOSING;
            if (send_ctrl_locked(c, UN_VSOCK_OP_SHUTDOWN, UN_VSOCK_SHUT_RCV | UN_VSOCK_SHUT_SEND)) {
                raised = 1;
            }
            c->close_deadline_ns = un_monotonic_ns() + CLOSE_TIMEOUT_NS;
            timer_armed = 1;
        } else {
            flush_tx_locked(c, un_monotonic_ns(), &raised, &timer_armed);
        }
        pthread_cond_broadcast(&c->cv);
    }
    pthread_mutex_unlock(&v->mu);

    if (destroy) conn_destroy(c);
    vsock_notify(v, raised, timer_armed);
}

void un_vsock_reset(UnVsockConn* c) {
    if (c == NULL) return;
    UnVsock* v = c->vsock;
    int raised = 0;
    int destroy = 0;

    pthread_mutex_lock(&v->mu);
    destroy = close_conn_locked(c, UN_VSOCK_ECONNABORTED, !v->down, &raised);
    pthread_mutex_unlock(&v->mu);

    if (destroy) conn_destroy(c);
    vsock_notify(v, raised, 0);
}

void un_vsock_conn_release(UnVsockConn* c) {
    if (c == NULL) return;
    UnVsock* v = c->vsock;
    int destroy = 0;
    pthread_mutex_lock(&v->mu);
    destroy = conn_unref_locked(c);
    pthread_mutex_unlock(&v->mu);
    if (destroy) {
        conn_destroy(c);
    }
}

uint32_t un_vsock_conn_local_port(const UnVsockConn* c) {
    return c ? c->local_port : 0;
}

uint32_t un_vsock_conn_remote_port(const UnVsockConn* c) {
    return c ? c->remote_port : 0;
}

#ifdef UN_APP_TEST_HOOKS
void un_vsock_test_set_raise_hook(UnVsock* v, void (*hook)(void* ctx), void* ctx) {
    if (v == NULL) return;
    pthread_mutex_lock(&v->mu);
    v->test_raise_hook = hook;
    v->test_raise_hook_ctx = ctx;
    pthread_mutex_unlock(&v->mu);
}
#endif
