/* C-ABI app API (design D9, task 4.5).
 *
 * Thin owner around UnKernel and its kernel thread, usable from Swift, Kotlin
 * (JNI), an nshm extension, or the Rust macOS CLI.
 *
 * Task 4.5 exports the D9 subset: boot, write, resize, read (events), stop
 * (cooperative host stop), and set_jit (off only). `spawn` and graceful guest
 * `poweroff` arrive with vsock in task 4.3.
 *
 * Reader model: one reader at a time is expected; concurrent readers are
 * thread-safe but split console bytes between them in an unspecified way. */
#ifndef UN_APP_H
#define UN_APP_H

#include <stddef.h>
#include <stdint.h>

#include "un_kernel.h"
#include "un_wait.h"

typedef struct UnApp UnApp;

enum {
    UN_APP_OK = 0,
    UN_APP_EIO = -5,
    UN_APP_EINVAL = -22,
    UN_APP_EUNSUPPORTED = -95,
};

typedef struct UnAppConfig {
    UnKernelConfig kernel; /* as un_kernel_create */
    int jit;               /* 0 only in N1; non-zero is refused */
    /* Optional: called once on the kernel thread right after the guest has
     * ended (un_app_ended is then 1), whether or not output is still queued.
     * Must not block or call un_app_* (e.g. non-blocking write to a pipe).
     * Unlike the rest of the config (borrowed for un_app_boot only), on_end
     * and on_end_ctx are kept and may be called until un_app_free has joined
     * the kernel thread. */
    void (*on_end)(void* ctx);
    void* on_end_ctx;
} UnAppConfig;
/* The config and everything it points to (paths, UnBootOverrides, a custom
 * initrd, the cmdline) are borrowed for the un_app_boot call only. */

/* Creates the kernel (un_kernel_create) and starts its thread (8 MiB stack),
 * which runs un_kernel_boot. Returns NULL + message on failure, with nothing
 * left running. */
UnApp* un_app_boot(const UnAppConfig* cfg, char* err, size_t err_len);

/* Console input and window resize (thread-safe). */
int un_app_write(UnApp* a, const uint8_t* data, size_t len);
int un_app_resize(UnApp* a, uint32_t cols, uint32_t rows);

typedef enum {
    UN_APP_EV_NONE = 0,
    UN_APP_EV_CONSOLE = 1,
    UN_APP_EV_EXIT = 2,
} UnAppEventType;

typedef struct UnAppEvent {
    UnAppEventType type;
    size_t len;          /* CONSOLE: bytes put in buf (or queued, when peeking) */
    UnKernelResult exit; /* EXIT: kind, reason, raw uint32 guest code, message */
    int status;          /* EXIT: JS CLI process status (0..255) */
} UnAppEvent;

/* Waits up to timeout_ms (< 0: forever, 0: non-blocking) for console bytes or
 * the end. Console bytes come before EXIT. With cap == 0, peeks without
 * consuming (reports CONSOLE with queued count if output is pending, else
 * EXIT/NONE). Returns UN_APP_OK or UN_APP_EINVAL. */
int un_app_read(UnApp* a, uint8_t* buf, size_t cap, int timeout_ms, UnAppEvent* ev);

/* The end, independent of queued output: 1 with *result filled once the guest
 * has ended, else 0. Never blocks. */
int un_app_ended(UnApp* a, UnKernelResult* result);

/* Cooperative host stop: takes effect at the guest's next safe point
 * (poll_oneoff, sched_yield, wasm_switch_to). Read EXIT to observe completion.
 * D9's graceful guest poweroff arrives with task 4.3. */
void un_app_stop(UnApp* a);

/* 0: UN_APP_OK; on != 0: UN_APP_EUNSUPPORTED (no JIT in N1). */
int un_app_set_jit(UnApp* a, int on);

/* Stops the guest if still running, joins the kernel thread, and frees.
 * Caller must ensure no other thread is in, or will enter, an un_app_* call
 * on `a`. Blocks until the guest reaches a safe point. */
void un_app_free(UnApp* a);

/* Diagnostics (thread-safe; forwards to un_wait_*). */
void un_app_wait_current(UnApp* a, UnWaitRecord* out);
int un_app_wait_watch(UnApp* a, uint64_t id);
int un_app_wait_watched(UnApp* a, uint64_t id, UnWaitRecord* out);

#ifdef UN_APP_TEST_HOOKS
/* Test-only hooks for the wait-boundary race regression test (tests/app.rs). */
void un_app_test_set_wait_hook(UnApp* a, void (*hook)(void* ctx), void* ctx);
int un_app_test_push_console(UnApp* a, const uint8_t* data, size_t len);
#endif

#endif
