/* kwtty v1 guest-agent client over virtio-vsock port 1022 (design D8, D9, task 4.3).
 *
 * Pure C (no Rust frames). Holds only a refcounted UnVsockConn* (never UnApp*
 * or UnKernel*), so freeing UnApp while a session is live cannot UAF.
 *
 * Whole-frame write serialization uses a deadline-bounded, cancellable writer
 * slot (slot_mu + slot_cv) so a writer blocked on wedged peer credit never
 * stalls control calls past their timeout bound. */
#ifndef UN_KWTTY_H
#define UN_KWTTY_H

#include <stddef.h>
#include <stdint.h>

#include "un_vsock.h"

enum {
    UN_KWTTY_PORT = 1022,
    UN_KWTTY_VERSION = 1,
    UN_KWTTY_MAX_WRITE = 4096,
    UN_KWTTY_MAX_PAYLOAD = 65535,
    UN_KWTTY_DEFAULT_TIMEOUT_MS = 30000,
    UN_KWTTY_CTRL_TIMEOUT_MS = 5000,
};

enum {
    UN_KWTTY_FRAME_OPEN = 1,
    UN_KWTTY_FRAME_OPENED = 1,
    UN_KWTTY_FRAME_DATA = 2,
    UN_KWTTY_FRAME_RESIZE = 3,
    UN_KWTTY_FRAME_EXIT = 4,
    UN_KWTTY_FRAME_ERROR = 5,
    UN_KWTTY_FRAME_SIGNAL = 6,
    UN_KWTTY_FRAME_EOF = 7,
    UN_KWTTY_FRAME_STDERR = 8,
};

typedef enum {
    UN_SPAWN_PTY = 0,
    UN_SPAWN_PIPES = 1,
} UnAppSpawnMode;

typedef struct UnAppSpawnConfig {
    const char* file;        /* required, non-empty */
    const char* const* args; /* optional: argc items after file */
    size_t argc;
    const char* const* env;  /* optional: envc "KEY=VAL" items */
    size_t envc;
    const char* cwd;         /* optional, non-empty if non-NULL */
    const char* user;        /* optional: NULL = default ("user" -> "" fallback) */
    const char* term;        /* optional: PTY TERM (NULL = "xterm-256color") */
    UnAppSpawnMode mode;     /* UN_SPAWN_PTY or UN_SPAWN_PIPES */
    uint16_t cols;           /* PTY only; 0 = 80 */
    uint16_t rows;           /* PTY only; 0 = 24 */
    int timeout_ms;          /* connect+OPENED timeout; <= 0 = 30000 ms */
} UnAppSpawnConfig;

typedef enum {
    UN_PROC_EV_NONE = 0,
    UN_PROC_EV_STDOUT = 1, /* PTY output or PIPES stdout */
    UN_PROC_EV_STDERR = 2, /* PIPES stderr */
    UN_PROC_EV_EXIT = 3,
} UnAppProcEventType;

typedef enum {
    UN_PROC_END_EXIT = 1,
    UN_PROC_END_SIGNAL = 2,
    UN_PROC_END_LOST = 3,
    UN_PROC_END_ERROR = 4,
} UnAppProcEndKind;

typedef struct UnAppProcEvent {
    UnAppProcEventType type;
    size_t len;
    UnAppProcEndKind end_kind;
    int exit_code;     /* END_EXIT: 0..255 */
    int signal;        /* END_SIGNAL: guest signal number */
    int core_dumped;   /* END_SIGNAL: 0 or 1 */
    int status;        /* exit_code, 128 + signal, or 255 on LOST/ERROR */
    char message[256]; /* NUL-terminated detail on LOST/ERROR */
} UnAppProcEvent;

typedef void (*un_diag_fn)(void* ctx, const char* msg);

typedef struct UnKwttySession UnKwttySession;

/* Opens a kwtty session on `vsock` (port 1022) with connect retry (100 ms)
 * and per-vsock cached default-user fallback. Returns NULL on failure and
 * sets *out_rc (UN_APP_* code) and err. */
UnKwttySession* un_kwtty_open(
    UnVsock* vsock,
    const UnAppSpawnConfig* cfg,
    un_diag_fn on_diag,
    void* on_diag_ctx,
    int* out_rc,
    char* err,
    size_t err_len
);

uint32_t un_kwtty_pid(const UnKwttySession* s);
int un_kwtty_write(
    UnKwttySession* s,
    const uint8_t* data,
    size_t len,
    int timeout_ms,
    size_t* written
);
int un_kwtty_close_stdin_deadline(UnKwttySession* s, uint64_t deadline_ns);
int un_kwtty_close_stdin(UnKwttySession* s);
int un_kwtty_resize(UnKwttySession* s, uint16_t cols, uint16_t rows);
int un_kwtty_kill(UnKwttySession* s, const char* signal_name, int timeout_ms);
void un_kwtty_cancel(UnKwttySession* s);
int un_kwtty_read(
    UnKwttySession* s,
    uint8_t* buf,
    size_t cap,
    int timeout_ms,
    UnAppProcEvent* ev
);
void un_kwtty_free(UnKwttySession* s);

#endif
