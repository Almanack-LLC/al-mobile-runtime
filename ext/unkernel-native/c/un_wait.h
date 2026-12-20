/* Idle wait, yield, and exit (design D3 "The other imports", task 3.3).
 *
 * Implements WASI preview1 poll_oneoff, sched_yield, and proc_exit in the C
 * layer (design D2):
 * - poll_oneoff checks subscriptions; if none is ready, blocks the kernel
 *   thread on a condition variable until the earliest clock deadline, an I/O
 *   completion posted by another thread, or a host wakeup; then writes ready
 *   events.
 * - sched_yield drains host completion queues and returns success without
 *   switching fibers.
 * - proc_exit records the exit code and transfers to the root context via
 *   un_host.c; it never returns. */
#ifndef UN_WAIT_H
#define UN_WAIT_H

#include <stddef.h>
#include <stdint.h>

/* WASI preview1 errno values used by poll_oneoff / sched_yield. */
enum {
    UN_WASI_ESUCCESS = 0,
    UN_WASI_EBADF = 8,
    UN_WASI_EFAULT = 21,
    UN_WASI_EINVAL = 28,
};

/* WASI preview1 event types and clock constants (matches core.mjs). */
enum {
    UN_WASI_EVENTTYPE_CLOCK = 0,
    UN_WASI_EVENTTYPE_FD_READ = 1,
    UN_WASI_EVENTTYPE_FD_WRITE = 2,
};

enum {
    UN_WASI_CLOCK_REALTIME = 0,
    UN_WASI_CLOCK_MONOTONIC = 1,
};

enum {
    UN_WASI_SUBCLOCK_ABSTIME = 1,
};

typedef struct UnWaitState UnWaitState;

typedef void (*un_drain_fn)(void* ctx);

typedef struct UnWaitStats {
    uint64_t idles;
    uint64_t yields;
    uint64_t io_drained;
    uint64_t wakeups_drained;
} UnWaitStats;

UnWaitState* un_wait_new(void);
void un_wait_free(UnWaitState* st);

/* Optional hook invoked on the kernel thread whenever queues are drained
 * (on sched_yield and on wakeup from poll_oneoff). */
void un_wait_set_drain_cb(UnWaitState* st, un_drain_fn cb, void* ctx);

/* Thread-safe notifications from I/O or app threads. */
void un_wait_post_io(UnWaitState* st);
void un_wait_post_wakeup(UnWaitState* st);
void un_wait_set_stdin_queued(UnWaitState* st, size_t bytes);
/* Requests that the guest end with `reason` (e.g. host stop or trap
 * elsewhere): wakes any blocked poll_oneoff and transfers to root without
 * returning, matching the JS host's k.result check. */
void un_wait_request_end(UnWaitState* st, int reason);
/* Kernel thread only: if the guest is ending (un_wait_request_end or an
 * exit), transfers to the root context and does not return; otherwise
 * returns at once. The safe point of imports other than poll_oneoff and
 * sched_yield (wasm_switch_to). */
void un_wait_safe_point(UnWaitState* st);

/* Read current counters / exit status. */
UnWaitStats un_wait_stats(UnWaitState* st);
int un_wait_has_exited(UnWaitState* st);
uint32_t un_wait_exit_code(UnWaitState* st);

/* WASI preview1 imports (kernel thread only). */
uint32_t un_poll_oneoff(
    UnWaitState* st,
    uint8_t* mem,
    size_t mem_size,
    uint32_t inp,
    uint32_t out,
    uint32_t nsubs,
    uint32_t nevents
);
uint32_t un_sched_yield(UnWaitState* st);
void un_proc_exit(UnWaitState* st, uint32_t code) __attribute__((noreturn));

/* Guarded helpers for testing terminal transfers from Rust (run inside
 * un_call_guarded so the C layer performs the longjmp back to root). Sets
 * *after_reached to 1 only if the call erroneously returns. */
int un_test_guarded_proc_exit(UnWaitState* st, uint32_t code, int* after_reached);
int un_test_guarded_poll_oneoff(
    UnWaitState* st,
    uint8_t* mem,
    size_t mem_size,
    uint32_t inp,
    uint32_t out,
    uint32_t nsubs,
    uint32_t nevents,
    uint32_t* wasi_rc,
    int* after_reached
);
int un_test_guarded_sched_yield(UnWaitState* st, uint32_t* wasi_rc, int* after_reached);

/* Monotonic / thread-CPU clocks in nanoseconds (for tests and measurements). */
uint64_t un_monotonic_ns(void);
uint64_t un_realtime_ns(void);
uint64_t un_thread_cpu_ns(void);

#endif
