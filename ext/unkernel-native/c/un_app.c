/* C-ABI app API (design D9, task 4.5); see un_app.h. */
#include "un_app.h"

#include <errno.h>
#include <pthread.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#define NS_PER_MS 1000000ULL
#define NS_PER_SEC 1000000000ULL
#define KERNEL_THREAD_STACK (8u * 1024u * 1024u)

struct UnApp {
    UnKernel* kernel;
    pthread_t thread;
    pthread_mutex_t mu;
    pthread_cond_t cv;
    int ended;
    uint64_t gen;
    UnKernelResult result;
    void (*on_end)(void* ctx);
    void* on_end_ctx;
    un_diag_fn on_diag;
    void* on_diag_ctx;
#ifdef UN_APP_TEST_HOOKS
    /* One-shot test hook run inside un_app_read after the predicate check
     * and before waiting, while a->mu is held. */
    void (*wait_hook)(void* ctx);
    void* wait_hook_ctx;
#endif
};

static void errf(char* err, size_t n, const char* fmt, ...) {
    if (err == NULL || n == 0) return;
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(err, n, fmt, ap);
    va_end(ap);
}

static int exit_status_of(const UnKernelResult* r) {
    switch (r->kind) {
    case UN_END_HALT:
        return (int)(r->exit_code & 0xffu);
    case UN_END_PANIC:
        return 253;
    case UN_END_TRAP:
        return 254;
    case UN_END_FATAL:
        return 255;
    case UN_END_STOPPED:
        return 0;
    default:
        return 255;
    }
}

/* Called by un_wasi after queuing console stdout bytes, with wasi->mu released.
 * Lock order: a->mu -> wasi->mu (never reversed). */
static void on_wasi_output(void* ctx) {
    UnApp* a = ctx;
    pthread_mutex_lock(&a->mu);
    a->gen++;
    pthread_cond_broadcast(&a->cv);
    pthread_mutex_unlock(&a->mu);
}

static void* kernel_thread_main(void* arg) {
    UnApp* a = arg;
    UnKernelResult res;
    memset(&res, 0, sizeof res);
    un_kernel_boot(a->kernel, &res);

    pthread_mutex_lock(&a->mu);
    a->result = res;
    a->ended = 1;
    a->gen++;
    pthread_cond_broadcast(&a->cv);
    void (*on_end)(void*) = a->on_end;
    void* on_end_ctx = a->on_end_ctx;
    pthread_mutex_unlock(&a->mu);

    if (on_end != NULL) {
        on_end(on_end_ctx);
    }
    return NULL;
}

UnApp* un_app_boot(const UnAppConfig* cfg, char* err, size_t err_len) {
    if (cfg == NULL) {
        errf(err, err_len, "un_app_boot: NULL config");
        return NULL;
    }
    if (cfg->jit != 0) {
        errf(err, err_len, "JIT is not supported in N1");
        return NULL;
    }

    UnKernel* k = un_kernel_create(&cfg->kernel, err, err_len);
    if (k == NULL) {
        return NULL;
    }

    UnApp* a = calloc(1, sizeof *a);
    if (a == NULL) {
        un_kernel_free(k);
        errf(err, err_len, "cannot allocate UnApp");
        return NULL;
    }
    a->kernel = k;
    a->on_end = cfg->on_end;
    a->on_end_ctx = cfg->on_end_ctx;
    a->on_diag = cfg->on_diag;
    a->on_diag_ctx = cfg->on_diag_ctx;

    if (pthread_mutex_init(&a->mu, NULL) != 0) {
        un_kernel_free(k);
        free(a);
        errf(err, err_len, "cannot initialize UnApp mutex");
        return NULL;
    }

    pthread_condattr_t cattr;
    if (pthread_condattr_init(&cattr) != 0) {
        pthread_mutex_destroy(&a->mu);
        un_kernel_free(k);
        free(a);
        errf(err, err_len, "cannot initialize UnApp condattr");
        return NULL;
    }
#if !defined(__APPLE__)
    pthread_condattr_setclock(&cattr, CLOCK_MONOTONIC);
#endif
    int crc = pthread_cond_init(&a->cv, &cattr);
    pthread_condattr_destroy(&cattr);
    if (crc != 0) {
        pthread_mutex_destroy(&a->mu);
        un_kernel_free(k);
        free(a);
        errf(err, err_len, "cannot initialize UnApp condvar");
        return NULL;
    }

    un_kernel_set_output_cb(k, on_wasi_output, a);

    pthread_attr_t tattr;
    if (pthread_attr_init(&tattr) != 0) {
        un_kernel_set_output_cb(k, NULL, NULL);
        pthread_cond_destroy(&a->cv);
        pthread_mutex_destroy(&a->mu);
        un_kernel_free(k);
        free(a);
        errf(err, err_len, "cannot initialize kernel thread attributes");
        return NULL;
    }
    (void)pthread_attr_setstacksize(&tattr, KERNEL_THREAD_STACK);
    int trc = pthread_create(&a->thread, &tattr, kernel_thread_main, a);
    pthread_attr_destroy(&tattr);
    if (trc != 0) {
        un_kernel_set_output_cb(k, NULL, NULL);
        pthread_cond_destroy(&a->cv);
        pthread_mutex_destroy(&a->mu);
        un_kernel_free(k);
        free(a);
        errf(err, err_len, "cannot start kernel thread (errno %d)", trc);
        return NULL;
    }
    return a;
}

int un_app_write(UnApp* a, const uint8_t* data, size_t len) {
    if (a == NULL || (len > 0 && data == NULL)) return UN_APP_EINVAL;
    return un_kernel_push_stdin(a->kernel, data, len) == 0 ? UN_APP_OK : UN_APP_EIO;
}

int un_app_resize(UnApp* a, uint32_t cols, uint32_t rows) {
    if (a == NULL) return UN_APP_EINVAL;
    un_kernel_set_console_size(a->kernel, cols, rows);
    return UN_APP_OK;
}

int un_app_read(UnApp* a, uint8_t* buf, size_t cap, int timeout_ms, UnAppEvent* ev) {
    if (a == NULL || ev == NULL || (cap > 0 && buf == NULL)) return UN_APP_EINVAL;
    memset(ev, 0, sizeof *ev);

    uint64_t deadline = UINT64_MAX;
    if (timeout_ms > 0) {
        uint64_t now = un_monotonic_ns();
        uint64_t add = (uint64_t)timeout_ms * NS_PER_MS;
        deadline = (UINT64_MAX - now < add) ? UINT64_MAX : now + add;
    }

    pthread_mutex_lock(&a->mu);
    for (;;) {
        if (cap == 0) {
            size_t pend = un_kernel_console_pending(a->kernel);
            if (pend > 0) {
                ev->type = UN_APP_EV_CONSOLE;
                ev->len = pend;
                pthread_mutex_unlock(&a->mu);
                return UN_APP_OK;
            }
        } else {
            size_t n = un_kernel_take_console(a->kernel, buf, cap);
            if (n > 0) {
                ev->type = UN_APP_EV_CONSOLE;
                ev->len = n;
                pthread_mutex_unlock(&a->mu);
                return UN_APP_OK;
            }
        }

        if (a->ended) {
            ev->type = UN_APP_EV_EXIT;
            ev->exit = a->result;
            ev->status = exit_status_of(&a->result);
            pthread_mutex_unlock(&a->mu);
            return UN_APP_OK;
        }

        if (timeout_ms == 0) {
            ev->type = UN_APP_EV_NONE;
            pthread_mutex_unlock(&a->mu);
            return UN_APP_OK;
        }

        uint64_t rem_ns = UINT64_MAX;
        if (timeout_ms > 0) {
            uint64_t now = un_monotonic_ns();
            if (now >= deadline) {
                ev->type = UN_APP_EV_NONE;
                pthread_mutex_unlock(&a->mu);
                return UN_APP_OK;
            }
            rem_ns = deadline - now;
        }

#ifdef UN_APP_TEST_HOOKS
        if (a->wait_hook != NULL) {
            void (*h)(void*) = a->wait_hook;
            void* hctx = a->wait_hook_ctx;
            a->wait_hook = NULL;
            a->wait_hook_ctx = NULL;
            h(hctx);
        }
#endif

        if (timeout_ms < 0) {
            pthread_cond_wait(&a->cv, &a->mu);
        } else {
#if defined(__APPLE__)
            struct timespec rel;
            rel.tv_sec = (time_t)(rem_ns / NS_PER_SEC);
            rel.tv_nsec = (long)(rem_ns % NS_PER_SEC);
            (void)pthread_cond_timedwait_relative_np(&a->cv, &a->mu, &rel);
#else
            (void)rem_ns;
            struct timespec abs_ts;
            abs_ts.tv_sec = (time_t)(deadline / NS_PER_SEC);
            abs_ts.tv_nsec = (long)(deadline % NS_PER_SEC);
            (void)pthread_cond_timedwait(&a->cv, &a->mu, &abs_ts);
#endif
        }
    }
}

int un_app_ended(UnApp* a, UnKernelResult* result) {
    if (a == NULL) return 0;
    pthread_mutex_lock(&a->mu);
    int e = a->ended;
    if (e && result != NULL) {
        *result = a->result;
    }
    pthread_mutex_unlock(&a->mu);
    return e;
}

void un_app_stop(UnApp* a) {
    if (a == NULL) return;
    un_kernel_request_end(a->kernel);
}

int un_app_set_jit(UnApp* a, int on) {
    if (a == NULL) return UN_APP_EINVAL;
    return on == 0 ? UN_APP_OK : UN_APP_EUNSUPPORTED;
}

UnAppProc* un_app_spawn(
    UnApp* a,
    const UnAppSpawnConfig* cfg,
    int* out_rc,
    char* err,
    size_t err_len
) {
    if (a == NULL) {
        if (out_rc != NULL) *out_rc = UN_APP_EINVAL;
        errf(err, err_len, "un_app_spawn: NULL app");
        return NULL;
    }
    return un_kwtty_open(
        un_kernel_vsock(a->kernel), cfg, a->on_diag, a->on_diag_ctx, out_rc, err, err_len
    );
}

uint32_t un_app_proc_pid(const UnAppProc* p) {
    return un_kwtty_pid(p);
}

int un_app_proc_write(
    UnAppProc* p,
    const uint8_t* data,
    size_t len,
    int timeout_ms,
    size_t* written
) {
    return un_kwtty_write(p, data, len, timeout_ms, written);
}

int un_app_proc_close_stdin(UnAppProc* p) {
    return un_kwtty_close_stdin(p);
}

int un_app_proc_resize(UnAppProc* p, uint16_t cols, uint16_t rows) {
    return un_kwtty_resize(p, cols, rows);
}

int un_app_proc_kill(UnAppProc* p, const char* signal_name, int timeout_ms) {
    return un_kwtty_kill(p, signal_name, timeout_ms);
}

void un_app_proc_cancel(UnAppProc* p) {
    un_kwtty_cancel(p);
}

int un_app_proc_read(
    UnAppProc* p,
    uint8_t* buf,
    size_t cap,
    int timeout_ms,
    UnAppProcEvent* ev
) {
    return un_kwtty_read(p, buf, cap, timeout_ms, ev);
}

void un_app_proc_free(UnAppProc* p) {
    un_kwtty_free(p);
}

int un_app_poweroff(UnApp* a, int timeout_ms) {
    if (a == NULL) return UN_APP_EINVAL;

    int budget_ms = (timeout_ms > 0) ? timeout_ms : UN_KWTTY_DEFAULT_TIMEOUT_MS;
    uint64_t now = un_monotonic_ns();
    uint64_t add = (uint64_t)budget_ms * NS_PER_MS;
    uint64_t deadline = (UINT64_MAX - now < add) ? UINT64_MAX : now + add;

    /* Already ended? */
    pthread_mutex_lock(&a->mu);
    if (a->ended) {
        int ok = (a->result.kind == UN_END_HALT && a->result.exit_code == 0);
        pthread_mutex_unlock(&a->mu);
        return ok ? UN_APP_OK : UN_APP_EIO;
    }
    pthread_mutex_unlock(&a->mu);

    UnAppSpawnConfig scfg;
    memset(&scfg, 0, sizeof scfg);
    scfg.file = "/sbin/poweroff";
    scfg.user = "root";
    scfg.mode = UN_SPAWN_PIPES;
    scfg.timeout_ms = budget_ms;

    int src = UN_APP_OK;
    UnAppProc* p = un_app_spawn(a, &scfg, &src, NULL, 0);
    if (p == NULL) {
        if (src == UN_APP_ENODEV || src == UN_APP_ETIMEDOUT) return src;
        if (src != UN_APP_ECONNABORTED) return src;
        /* ECONNABORTED: guest ended while connecting — inspect a->result below. */
    } else {
        /* Close stdin with our deadline, then read until EXIT/LOST before
         * freeing so we never send OP_RST while /sbin/poweroff is signaling init. */
        (void)un_kwtty_close_stdin_deadline(p, deadline);
        uint8_t discard[1024];
        for (;;) {
            uint64_t t = un_monotonic_ns();
            if (t >= deadline) break;
            uint64_t rem_ms = (deadline - t + NS_PER_MS - 1) / NS_PER_MS;
            int r_tmo = rem_ms > (uint64_t)INT32_MAX ? INT32_MAX : (int)rem_ms;
            UnAppProcEvent ev;
            int rrc = un_app_proc_read(p, discard, sizeof discard, r_tmo, &ev);
            if (rrc != UN_APP_OK || ev.type == UN_PROC_EV_EXIT) break;
        }
        un_app_proc_free(p);
    }

    /* Wait for guest kernel to finish halting until deadline. */
    pthread_mutex_lock(&a->mu);
    while (!a->ended) {
        uint64_t t = un_monotonic_ns();
        if (t >= deadline) {
            pthread_mutex_unlock(&a->mu);
            return UN_APP_ETIMEDOUT;
        }
        uint64_t rem_ns = deadline - t;
#if defined(__APPLE__)
        struct timespec rel;
        rel.tv_sec = (time_t)(rem_ns / NS_PER_SEC);
        rel.tv_nsec = (long)(rem_ns % NS_PER_SEC);
        (void)pthread_cond_timedwait_relative_np(&a->cv, &a->mu, &rel);
#else
        (void)rem_ns;
        struct timespec abs_ts;
        abs_ts.tv_sec = (time_t)(deadline / NS_PER_SEC);
        abs_ts.tv_nsec = (long)(deadline % NS_PER_SEC);
        (void)pthread_cond_timedwait(&a->cv, &a->mu, &abs_ts);
#endif
    }
    int ok = (a->result.kind == UN_END_HALT && a->result.exit_code == 0);
    pthread_mutex_unlock(&a->mu);
    return ok ? UN_APP_OK : UN_APP_EIO;
}

void un_app_free(UnApp* a) {
    if (a == NULL) return;
    un_kernel_request_end(a->kernel);
    pthread_join(a->thread, NULL);
    un_kernel_set_output_cb(a->kernel, NULL, NULL);
    un_kernel_free(a->kernel);
    pthread_cond_destroy(&a->cv);
    pthread_mutex_destroy(&a->mu);
    free(a);
}

void un_app_wait_current(UnApp* a, UnWaitRecord* out) {
    un_kernel_wait_current(a ? a->kernel : NULL, out);
}

int un_app_wait_watch(UnApp* a, uint64_t id) {
    return un_kernel_wait_watch(a ? a->kernel : NULL, id);
}

int un_app_wait_watched(UnApp* a, uint64_t id, UnWaitRecord* out) {
    return un_kernel_wait_watched(a ? a->kernel : NULL, id, out);
}

#ifdef UN_APP_TEST_HOOKS
void un_app_test_set_wait_hook(UnApp* a, void (*hook)(void* ctx), void* ctx) {
    if (a == NULL) return;
    pthread_mutex_lock(&a->mu);
    a->wait_hook = hook;
    a->wait_hook_ctx = ctx;
    pthread_mutex_unlock(&a->mu);
}

int un_app_test_push_console(UnApp* a, const uint8_t* data, size_t len) {
    if (a == NULL) return UN_APP_EINVAL;
    return un_kernel_push_console_out(a->kernel, data, len) == 0 ? UN_APP_OK : UN_APP_EIO;
}
#endif
