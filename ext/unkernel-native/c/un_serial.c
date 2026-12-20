/* Standalone serial device module (design D8, task 4.1 follow-up).
 * Pure C, faithful port of core.mjs SerialDevice (~5028-5300). */
#include "un_serial.h"

#include <pthread.h>
#include <stdlib.h>
#include <string.h>

#include "un_wait.h"

#define WANTED_COOLDOWN_NS 1000000000ULL

typedef struct {
    uint8_t* data;
    size_t head;
    size_t len;
    size_t cap;
} SerialQueue;

static void sq_free(SerialQueue* q) {
    free(q->data);
    memset(q, 0, sizeof *q);
}

static void sq_clear(SerialQueue* q) {
    q->head = 0;
    q->len = 0;
}

static int sq_push(SerialQueue* q, const uint8_t* src, size_t n) {
    if (n == 0) return 0;
    if (q->len > SIZE_MAX - n) return -1;
    size_t need = q->len + n;
    if (need > q->cap) {
        size_t new_cap = q->cap ? q->cap : 4096;
        while (new_cap < need) {
            if (new_cap > SIZE_MAX / 2) return -1;
            new_cap *= 2;
        }
        uint8_t* buf = malloc(new_cap);
        if (buf == NULL) return -1;
        if (q->len > 0) {
            size_t first = q->cap - q->head;
            if (first > q->len) first = q->len;
            memcpy(buf, q->data + q->head, first);
            if (q->len > first) {
                memcpy(buf + first, q->data, q->len - first);
            }
        }
        free(q->data);
        q->data = buf;
        q->head = 0;
        q->cap = new_cap;
    }
    size_t tail = (q->head + q->len) % q->cap;
    size_t first = q->cap - tail;
    if (first > n) first = n;
    memcpy(q->data + tail, src, first);
    if (n > first) {
        memcpy(q->data, src + first, n - first);
    }
    q->len += n;
    return 0;
}

static size_t sq_pop(SerialQueue* q, uint8_t* dst, size_t max) {
    size_t take = max < q->len ? max : q->len;
    if (take == 0) return 0;
    size_t first = q->cap - q->head;
    if (first > take) first = take;
    memcpy(dst, q->data + q->head, first);
    if (take > first) {
        memcpy(dst + first, q->data, take - first);
    }
    q->head = (q->head + take) % q->cap;
    q->len -= take;
    if (q->len == 0) q->head = 0;
    return take;
}

static int range_ok(size_t mem_size, uint64_t off, size_t len) {
    return off <= (uint64_t)mem_size && (uint64_t)len <= (uint64_t)mem_size - off;
}

typedef struct {
    int attached;
    int open;
    int hung;
    uint32_t gen;
    size_t tx_out;
    int tx_short;
    uint32_t levels;
    uint32_t events;
    int wanted_sent;
    uint64_t last_wanted_ns;
    SerialQueue rx;
} SerialPort;

struct UnSerial {
    pthread_mutex_t mu;
    uint32_t nports;
    int probed;
    un_serial_raise_fn raise_fn;
    void* raise_ctx;
    un_serial_send_fn send_fn;
    void* send_ctx;
    uint8_t tx_buf[UN_SERIAL_TX_WINDOW];
    SerialPort ports[UN_SERIAL_MAX_PORTS];
};

UnSerial* un_serial_new(
    uint32_t nports,
    un_serial_raise_fn raise_fn,
    void* raise_ctx,
    un_serial_send_fn send_fn,
    void* send_ctx
) {
    UnSerial* s = calloc(1, sizeof *s);
    if (s == NULL) return NULL;
    if (pthread_mutex_init(&s->mu, NULL) != 0) {
        free(s);
        return NULL;
    }
    s->nports = nports > UN_SERIAL_MAX_PORTS ? UN_SERIAL_MAX_PORTS : nports;
    s->raise_fn = raise_fn;
    s->raise_ctx = raise_ctx;
    s->send_fn = send_fn;
    s->send_ctx = send_ctx;
    return s;
}

void un_serial_free(UnSerial* s) {
    if (s == NULL) return;
    for (uint32_t i = 0; i < s->nports; i++) {
        sq_free(&s->ports[i].rx);
    }
    pthread_mutex_destroy(&s->mu);
    free(s);
}

static void maybe_raise(UnSerial* s, int should_raise) {
    if (should_raise && s->raise_fn != NULL) {
        s->raise_fn(s->raise_ctx);
    }
}

static void maybe_send(UnSerial* s, const UnSerialMsg* msg) {
    if (s->send_fn != NULL) {
        s->send_fn(s->send_ctx, msg);
    }
}

/* ---- host -> device --------------------------------------------------- */

void un_serial_host_attached(UnSerial* s, uint32_t port, int on) {
    if (s == NULL || port >= s->nports) return;
    pthread_mutex_lock(&s->mu);
    /* Matches core.mjs: attached only flips the flag; hangup arrives via event 4096. */
    s->ports[port].attached = on ? 1 : 0;
    pthread_mutex_unlock(&s->mu);
}

void un_serial_host_levels(UnSerial* s, uint32_t port, uint32_t levels) {
    if (s == NULL || port >= s->nports) return;
    int do_raise = 0;
    pthread_mutex_lock(&s->mu);
    SerialPort* p = &s->ports[port];
    int changed = (p->levels != levels);
    p->levels = levels;
    if (changed && p->open && !p->hung) {
        p->events |= UN_SERIAL_EV_SIGNALS;
        do_raise = 1;
    }
    pthread_mutex_unlock(&s->mu);
    maybe_raise(s, do_raise);
}

int un_serial_host_rx(UnSerial* s, uint32_t port, uint32_t gen, const uint8_t* data, size_t len) {
    if (s == NULL || port >= s->nports || len == 0 || data == NULL) return 0;
    int accepted = 0;
    pthread_mutex_lock(&s->mu);
    SerialPort* p = &s->ports[port];
    if (gen == p->gen && p->open && !p->hung) {
        if (sq_push(&p->rx, data, len) == 0) {
            p->events |= UN_SERIAL_EV_RX;
            accepted = 1;
        }
    }
    pthread_mutex_unlock(&s->mu);
    maybe_raise(s, accepted);
    return accepted;
}

void un_serial_host_written(UnSerial* s, uint32_t port, uint32_t gen, size_t n) {
    if (s == NULL || port >= s->nports) return;
    int do_raise = 0;
    pthread_mutex_lock(&s->mu);
    SerialPort* p = &s->ports[port];
    if (gen == p->gen && p->open && !p->hung) {
        p->tx_out = p->tx_out > n ? p->tx_out - n : 0;
        if (p->tx_short && p->tx_out <= UN_SERIAL_TX_LOW_WATER) {
            p->tx_short = 0;
            p->events |= UN_SERIAL_EV_TX_LOW;
            do_raise = 1;
        }
    }
    pthread_mutex_unlock(&s->mu);
    maybe_raise(s, do_raise);
}

void un_serial_host_event(UnSerial* s, uint32_t port, uint32_t gen, uint32_t bits) {
    if (s == NULL || port >= s->nports) return;
    int do_raise = 0;
    pthread_mutex_lock(&s->mu);
    SerialPort* p = &s->ports[port];
    if (gen == p->gen && p->open && !p->hung) {
        if (bits & UN_SERIAL_EV_HANGUP) {
            p->hung = 1;
            p->tx_out = 0;
            if (p->tx_short) {
                p->tx_short = 0;
                p->events |= UN_SERIAL_EV_TX_LOW;
            }
            sq_clear(&p->rx);
        }
        p->events |= bits;
        do_raise = 1;
    }
    pthread_mutex_unlock(&s->mu);
    maybe_raise(s, do_raise);
}

/* ---- kernel -> device imports ----------------------------------------- */

int32_t un_serial_init(UnSerial* s) {
    if (s == NULL) return -19;
    pthread_mutex_lock(&s->mu);
    s->probed = 1;
    uint32_t n = s->nports;
    pthread_mutex_unlock(&s->mu);
    if (n == 0) return -19;
    UnSerialMsg msg = {0};
    msg.op = UN_SERIAL_MSG_INIT;
    msg.ports = n;
    maybe_send(s, &msg);
    return (int32_t)n;
}

int32_t un_serial_open(UnSerial* s, uint32_t port) {
    if (s == NULL || port >= s->nports) return -19;
    int send_wanted = 0;
    int opened = 0;
    uint32_t gen = 0;

    pthread_mutex_lock(&s->mu);
    SerialPort* p = &s->ports[port];
    if (!p->attached) {
        uint64_t now = un_monotonic_ns();
        if (!p->wanted_sent || now - p->last_wanted_ns >= WANTED_COOLDOWN_NS) {
            p->wanted_sent = 1;
            p->last_wanted_ns = now;
            send_wanted = 1;
        }
    } else {
        p->open = 1;
        p->gen++;
        p->hung = 0;
        sq_clear(&p->rx);
        p->tx_out = 0;
        p->tx_short = 0;
        p->events = 0;
        gen = p->gen;
        opened = 1;
    }
    pthread_mutex_unlock(&s->mu);

    if (send_wanted) {
        UnSerialMsg msg = {0};
        msg.op = UN_SERIAL_MSG_WANTED;
        msg.port = port;
        maybe_send(s, &msg);
    }
    if (!opened) return -19;

    UnSerialMsg msg = {0};
    msg.op = UN_SERIAL_MSG_OPEN;
    msg.port = port;
    msg.gen = gen;
    maybe_send(s, &msg);
    return 0;
}

void un_serial_close(UnSerial* s, uint32_t port) {
    if (s == NULL || port >= s->nports) return;
    int was_open = 0;
    pthread_mutex_lock(&s->mu);
    SerialPort* p = &s->ports[port];
    was_open = p->open;
    p->open = 0;
    p->hung = 0;
    sq_clear(&p->rx);
    p->tx_out = 0;
    p->tx_short = 0;
    p->events = 0;
    pthread_mutex_unlock(&s->mu);

    if (was_open) {
        UnSerialMsg msg = {0};
        msg.op = UN_SERIAL_MSG_CLOSE;
        msg.port = port;
        maybe_send(s, &msg);
    }
}

void un_serial_config(UnSerial* s, uint32_t port, uint32_t baud, uint32_t cfg) {
    if (s == NULL || port >= s->nports) return;
    UnSerialMsg msg = {0};
    msg.op = UN_SERIAL_MSG_CONFIG;
    msg.port = port;
    msg.baud = baud;
    msg.cfg = cfg;
    maybe_send(s, &msg);
}

int32_t un_serial_write(UnSerial* s, uint8_t* mem, size_t mem_size, uint32_t port, uint64_t buf, int32_t len) {
    if (s == NULL || port >= s->nports || len <= 0) return 0;

    size_t n = 0;
    int pass_through = 0;

    pthread_mutex_lock(&s->mu);
    SerialPort* p = &s->ports[port];
    if (!p->open || p->hung) {
        pass_through = 1;
    } else {
        size_t room = UN_SERIAL_TX_WINDOW > p->tx_out ? UN_SERIAL_TX_WINDOW - p->tx_out : 0;
        n = (size_t)len < room ? (size_t)len : room;
        if (n > 0 && (mem == NULL || !range_ok(mem_size, buf, n))) {
            n = 0;
        } else {
            if (n < (size_t)len) {
                p->tx_short = 1;
            }
            if (n > 0) {
                memcpy(s->tx_buf, mem + (size_t)buf, n);
                p->tx_out += n;
            }
        }
    }
    pthread_mutex_unlock(&s->mu);

    if (pass_through) return len;
    if (n > 0) {
        UnSerialMsg msg = {0};
        msg.op = UN_SERIAL_MSG_WRITE;
        msg.port = port;
        msg.data = s->tx_buf;
        msg.len = n;
        maybe_send(s, &msg);
    }
    return (int32_t)n;
}

int32_t un_serial_read(UnSerial* s, uint8_t* mem, size_t mem_size, uint32_t port, uint64_t buf, int32_t max) {
    if (s == NULL || port >= s->nports || max <= 0) return 0;

    pthread_mutex_lock(&s->mu);
    SerialPort* p = &s->ports[port];
    size_t take = (size_t)max < p->rx.len ? (size_t)max : p->rx.len;
    size_t n = 0;
    if (take > 0 && mem != NULL && range_ok(mem_size, buf, take)) {
        n = sq_pop(&p->rx, mem + (size_t)buf, take);
    }
    pthread_mutex_unlock(&s->mu);

    if (n > 0) {
        UnSerialMsg msg = {0};
        msg.op = UN_SERIAL_MSG_CONSUMED;
        msg.port = port;
        msg.len = n;
        maybe_send(s, &msg);
    }
    return (int32_t)n;
}

void un_serial_set_signals(UnSerial* s, uint32_t port, uint32_t signals) {
    if (s == NULL || port >= s->nports) return;
    UnSerialMsg msg = {0};
    msg.op = UN_SERIAL_MSG_SIGNALS;
    msg.port = port;
    msg.signals = signals & 7u;
    maybe_send(s, &msg);
}

uint32_t un_serial_status(UnSerial* s, uint32_t port) {
    if (s == NULL || port >= s->nports) return 0;
    pthread_mutex_lock(&s->mu);
    SerialPort* p = &s->ports[port];
    int empty = !p->open || p->hung || p->tx_out == 0;
    uint32_t st = p->levels
        | (p->attached ? UN_SERIAL_STATUS_ATTACHED : 0u)
        | (empty ? UN_SERIAL_STATUS_TX_EMPTY : 0u)
        | p->events;
    p->events = 0;
    pthread_mutex_unlock(&s->mu);
    return st;
}
