/* Standalone serial device module (design D8, task 4.1 follow-up).
 *
 * Pure C (no Rust frames on kernel fibers, design D2). Ports the pinned JS
 * host's `SerialDevice` kernel imports and host protocol from
 * `node-project/node_modules/unkernel/dist/_chunks/core.mjs` (~5028-5300). */
#ifndef UN_SERIAL_H
#define UN_SERIAL_H

#include <stddef.h>
#include <stdint.h>

enum {
    UN_SERIAL_MAX_PORTS = 4,
    UN_SERIAL_TX_WINDOW = 4096,
    UN_SERIAL_TX_LOW_WATER = 2048,
};

/* Event bits returned in un_serial_status() (matching core.mjs). */
enum {
    UN_SERIAL_EV_RX = 256,
    UN_SERIAL_EV_TX_LOW = 512,
    UN_SERIAL_EV_SIGNALS = 2048,
    UN_SERIAL_EV_HANGUP = 4096,
    UN_SERIAL_EV_BREAK = 65536,
    UN_SERIAL_EV_FRAMING = 1 << 17,
    UN_SERIAL_EV_PARITY = 1 << 18,
    UN_SERIAL_EV_OVERRUN = 1 << 19,
};

/* Status bits returned in un_serial_status() alongside levels & events. */
enum {
    UN_SERIAL_STATUS_ATTACHED = 16,
    UN_SERIAL_STATUS_TX_EMPTY = 32,
};

/* Outbound kernel->host messages (matching core.mjs SerialDevice.send). */
typedef enum {
    UN_SERIAL_MSG_INIT = 0,     /* ports */
    UN_SERIAL_MSG_WANTED = 1,   /* port (rate-limited to 1 s per port) */
    UN_SERIAL_MSG_OPEN = 2,     /* port, gen */
    UN_SERIAL_MSG_CLOSE = 3,    /* port (only if previously open) */
    UN_SERIAL_MSG_CONFIG = 4,   /* port, baud, cfg */
    UN_SERIAL_MSG_SIGNALS = 5,  /* port, signals (masked to & 7) */
    UN_SERIAL_MSG_WRITE = 6,    /* port, data, len */
    UN_SERIAL_MSG_CONSUMED = 7, /* port, len */
} UnSerialMsgOp;

typedef struct UnSerialMsg {
    UnSerialMsgOp op;
    uint32_t port;
    uint32_t gen;
    uint32_t baud;
    uint32_t cfg;
    uint32_t signals;
    uint32_t ports;
    const uint8_t* data;
    size_t len;
} UnSerialMsg;

typedef struct UnSerial UnSerial;

typedef void (*un_serial_raise_fn)(void* ctx);
typedef void (*un_serial_send_fn)(void* ctx, const UnSerialMsg* msg);

/* Creates a serial device. `nports` is clamped to UN_SERIAL_MAX_PORTS (4);
 * 0 disables the device (un_serial_init returns -19). Both callbacks may be
 * NULL and are always invoked outside the internal mutex.
 *
 * For UN_SERIAL_MSG_WRITE, `msg->data` points into an internal staging buffer
 * that is only valid while `send_fn` is running; `send_fn` must copy the
 * bytes before returning. */
UnSerial* un_serial_new(
    uint32_t nports,
    un_serial_raise_fn raise_fn,
    void* raise_ctx,
    un_serial_send_fn send_fn,
    void* send_ctx
);
void un_serial_free(UnSerial* s);

/* Host->device protocol (thread-safe, matches core.mjs SerialDevice.receive). */
void un_serial_host_attached(UnSerial* s, uint32_t port, int on);
void un_serial_host_levels(UnSerial* s, uint32_t port, uint32_t levels);
/* Returns 1 if accepted and queued, 0 if dropped (wrong gen, closed, hung, or empty). */
int un_serial_host_rx(UnSerial* s, uint32_t port, uint32_t gen, const uint8_t* data, size_t len);
void un_serial_host_written(UnSerial* s, uint32_t port, uint32_t gen, size_t n);
void un_serial_host_event(UnSerial* s, uint32_t port, uint32_t gen, uint32_t bits);

/* Kernel-side imports (matching core.mjs SerialDevice.imports).
 * Called only from the kernel thread. Guest buffer addresses are 64-bit
 * (memory64: unkernel.wasm declares serial read/write as (i32, i64, i32)). */
int32_t un_serial_init(UnSerial* s);
int32_t un_serial_open(UnSerial* s, uint32_t port);
void un_serial_close(UnSerial* s, uint32_t port);
void un_serial_config(UnSerial* s, uint32_t port, uint32_t baud, uint32_t cfg);
int32_t un_serial_write(UnSerial* s, uint8_t* mem, size_t mem_size, uint32_t port, uint64_t buf, int32_t len);
int32_t un_serial_read(UnSerial* s, uint8_t* mem, size_t mem_size, uint32_t port, uint64_t buf, int32_t max);
void un_serial_set_signals(UnSerial* s, uint32_t port, uint32_t signals);
uint32_t un_serial_status(UnSerial* s, uint32_t port);

#endif
