/* Tests of the kernel runner's import table and re-entry points, driven
 * by tests/kernel.rs. A real UnKernel (the pinned kernel instantiated, with
 * its hosts) runs test entries in place of _start and ret_from_fork; they
 * call the real import functions of c/un_imports.c the way the kernel
 * does. Not part of the guest-facing host. */
#include <pthread.h>
#include <stdio.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

#include "un_host.h"
#include "un_kernel_internal.h"

enum { LOG_MAX = 32 };
/* The scenario state is global (the test entries take no context); runs
 * are serialized so that tests may call un_kernel_test_run from parallel
 * threads (Rust's default test harness). */
static pthread_mutex_t RUN_LOCK = PTHREAD_MUTEX_INITIALIZER;
static int SCEN;
static uint64_t LOG[LOG_MAX];
static size_t NLOG;

static void logv(uint64_t v) {
    if (NLOG < LOG_MAX) LOG[NLOG++] = v;
}

/* The imports, by their w2c2 names. */
#define I(k) ((wasmModuleInstance*)&(k)->instance)
static U64 sw(UnKernel* k, U64 prev, U64 next, U32 is_new) {
    return m8_unkernelImport8_unkernel14_wasmX5FswitchX5Fto(I(k), prev, next, is_new, 0);
}
static void proc_exit(UnKernel* k, U32 code) {
    m8_unkernelImport22_wasiX5FsnapshotX5Fpreview19_procX5Fexit(I(k), code);
}

static uint32_t word(UnKernel* k) {
    return un_kernel_irq_word(k);
}
static void clear_word(UnKernel* k) {
    memset(k->memory->data + k->irq_addr, 0, 4);
}

static void put32(UnKernel* k, uint64_t at, uint32_t v) {
    memcpy(k->memory->data + at, &v, 4);
}
static void put64(UnKernel* k, uint64_t at, uint64_t v) {
    memcpy(k->memory->data + at, &v, 8);
}

static uint64_t now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000 + (uint64_t)ts.tv_nsec / 1000000;
}

static void* raise_later(void* arg) {
    usleep(50 * 1000);
    un_kernel_raise(arg, 0x40);
    return NULL;
}

/* Scratch space at the top of guest memory (above the kernel's data; the
 * kernel never runs here). */
static uint64_t scratch(UnKernel* k) {
    return k->memory->size - 4096;
}

static void test_start(UnKernel* k) {
    switch (SCEN) {
    case 1: /* an IRQ raised before a switch reaches the fresh task, then the resumed one */
        clear_word(k);
        un_kernel_raise(k, 0x10);
        logv(word(k)); /* not folded yet: 0 */
        sw(k, 1, 2, 1);
        logv(word(k)); /* folded when task 1 resumed: 0x20 */
        proc_exit(k, 0);
        return;
    case 2: { /* an IRQ raised by another thread during an idle poll_oneoff */
        clear_word(k);
        uint64_t s = scratch(k);
        memset(k->memory->data + s, 0, 4096);
        put64(k, s + 0, 7);                      /* userdata */
        k->memory->data[s + 8] = 0;              /* clock */
        put32(k, s + 16, 1);                     /* monotonic */
        put64(k, s + 24, 5000000000ull);         /* 5 s, relative */
        pthread_t t;
        pthread_create(&t, NULL, raise_later, k);
        uint64_t t0 = now_ms();
        U32 rc = m8_unkernelImport22_wasiX5FsnapshotX5Fpreview111_pollX5Foneoff(I(k), (U32)s, (U32)(s + 64),
                                                                                1, (U32)(s + 1024));
        uint64_t took = now_ms() - t0;
        pthread_join(t, NULL);
        logv(rc);
        logv(word(k));    /* 0x40, with no other import */
        logv(took < 2000); /* woken early */
        proc_exit(k, 0);
        return;
    }
    case 3: /* a stop request is seen at wasm_switch_to */
        un_kernel_request_end(k);
        sw(k, 1, 2, 1);
        logv(0xBAD);
        return;
    case 4: { /* proc_exit(253) is a panic carrying the stderr text */
        uint64_t s = scratch(k);
        static const char msg[] = "\n  Kernel panic - not syncing: boom  \n";
        memcpy(k->memory->data + s + 64, msg, sizeof msg - 1);
        put32(k, s, (U32)(s + 64));       /* iovec.buf */
        put32(k, s + 4, sizeof msg - 1);  /* iovec.len */
        U32 rc = m8_unkernelImport22_wasiX5FsnapshotX5Fpreview18_fdX5Fwrite(I(k), 2, (U32)s, 1, (U32)(s + 16));
        logv(rc);
        proc_exit(k, 253);
        return;
    }
    case 5: /* _start returning is fatal */
        return;
    case 6: /* wasm_snapshot_point with no snapshot requested; dump_stacktrace */
        logv(m8_unkernelImport8_unkernel19_wasmX5FsnapshotX5Fpoint(I(k), 0, 0, 0, 0));
        m8_unkernelImport8_unkernel20_wasmX5FdumpX5Fstacktrace(I(k), scratch(k), 8);
        logv(k->memory->data[scratch(k) + 7]); /* NUL at max - 1 */
        m8_unkernelImport8_unkernel20_wasmX5FdumpX5Fstacktrace(I(k), k->memory->size - 2, 8); /* outside: nothing */
        proc_exit(k, 9);
        return;
    }
}

static void test_ret_from_fork(UnKernel* k, uint64_t prev, uint64_t next) {
    switch (SCEN) {
    case 1:
        logv(prev);
        logv(next);
        logv(word(k)); /* folded before the fresh task ran: 0x10 */
        clear_word(k);
        un_kernel_raise(k, 0x20);
        sw(k, 2, 1, 0);
        logv(0xBAD);
        return;
    }
}

static int run_locked(int scen, const UnKernelConfig* cfg, uint64_t* log, size_t n, size_t* nlog,
                      UnKernelResult* result, uint32_t* after);

/* Runs scenario `scen` on a kernel made with `cfg`. Fills the log and the
 * result; returns the result's reason, or -1 if the kernel could not be
 * made. After the run, an IRQ raised is dropped: *after is the word then. */
int un_kernel_test_run(int scen, const UnKernelConfig* cfg, uint64_t* log, size_t n, size_t* nlog,
                       UnKernelResult* result, uint32_t* after) {
    pthread_mutex_lock(&RUN_LOCK);
    int reason = run_locked(scen, cfg, log, n, nlog, result, after);
    pthread_mutex_unlock(&RUN_LOCK);
    return reason;
}

static int run_locked(int scen, const UnKernelConfig* cfg, uint64_t* log, size_t n, size_t* nlog,
                      UnKernelResult* result, uint32_t* after) {
    SCEN = scen;
    NLOG = 0;
    char err[256];
    UnKernel* k = un_kernel_create(cfg, err, sizeof err);
    if (k == NULL) {
        snprintf(result->message, sizeof result->message, "%s", err);
        return -1;
    }
    k->start = test_start;
    k->ret_from_fork = test_ret_from_fork;
    int reason = un_kernel_boot(k, result);
    clear_word(k);
    un_kernel_raise(k, 0x80);
    un_kernel_fold_irqs(k);
    *after = word(k);
    un_kernel_free(k);
    for (size_t i = 0; i < NLOG && i < n; i++) log[i] = LOG[i];
    *nlog = NLOG;
    return reason;
}
