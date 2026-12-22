/* Idle wait, yield, and exit (design D3, task 3.3). */
#include "un_wait.h"

#include <errno.h>
#include <pthread.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#include "un_host.h"

#define SUB_SIZE 48u
#define EV_SIZE 32u
#define NS_PER_SEC 1000000000ULL
#define STACK_SUBS_CAP 16u

struct UnWaitState {
    pthread_mutex_t mu;
    pthread_cond_t cv;
    uint32_t pending_io;
    uint32_t pending_wakeup;
    uint32_t pending_input;
    size_t stdin_queued;
    int ending;
    int end_reason;
    int exited;
    uint32_t exit_code;
    UnWaitStats stats;
    un_drain_fn drain_cb;
    void* drain_ctx;
    un_timer_next_fn timer_next_cb;
    un_timer_tick_fn timer_tick_cb;
    void* timer_ctx;
    uint64_t timer_gen;
    uint64_t next_wait_id;
    UnWaitRecord current_wait;
    uint64_t watch_id;
    int watch_done;
    UnWaitRecord watched_wait;
};

typedef struct {
    uint64_t userdata;
    uint8_t tag;
    uint32_t clock_id;
    uint64_t deadline_ns;
    uint32_t fd;
} ParsedSub;

typedef struct {
    uint64_t userdata;
    uint16_t error;
    uint8_t type;
    uint64_t nbytes;
} ReadyEvent;

static uint64_t ts_to_ns(struct timespec ts) {
    if (ts.tv_sec < 0) return 0;
    return (uint64_t)ts.tv_sec * NS_PER_SEC + (uint64_t)ts.tv_nsec;
}

uint64_t un_monotonic_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return ts_to_ns(ts);
}

uint64_t un_realtime_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    return ts_to_ns(ts);
}

uint64_t un_thread_cpu_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_THREAD_CPUTIME_ID, &ts);
    return ts_to_ns(ts);
}

static uint64_t clock_now_ns(uint32_t clock_id) {
    return clock_id == UN_WASI_CLOCK_REALTIME ? un_realtime_ns() : un_monotonic_ns();
}

static uint16_t read_u16_le(const uint8_t* p) {
    return (uint16_t)p[0] | ((uint16_t)p[1] << 8);
}

static uint32_t read_u32_le(const uint8_t* p) {
    return (uint32_t)p[0]
        | ((uint32_t)p[1] << 8)
        | ((uint32_t)p[2] << 16)
        | ((uint32_t)p[3] << 24);
}

static uint64_t read_u64_le(const uint8_t* p) {
    return (uint64_t)read_u32_le(p) | ((uint64_t)read_u32_le(p + 4) << 32);
}

static void write_u16_le(uint8_t* p, uint16_t v) {
    p[0] = (uint8_t)(v & 0xffu);
    p[1] = (uint8_t)((v >> 8) & 0xffu);
}

static void write_u32_le(uint8_t* p, uint32_t v) {
    p[0] = (uint8_t)(v & 0xffu);
    p[1] = (uint8_t)((v >> 8) & 0xffu);
    p[2] = (uint8_t)((v >> 16) & 0xffu);
    p[3] = (uint8_t)((v >> 24) & 0xffu);
}

static void write_u64_le(uint8_t* p, uint64_t v) {
    write_u32_le(p, (uint32_t)(v & 0xffffffffULL));
    write_u32_le(p + 4, (uint32_t)(v >> 32));
}

UnWaitState* un_wait_new(void) {
    UnWaitState* st = calloc(1, sizeof *st);
    if (st == NULL) return NULL;
    if (pthread_mutex_init(&st->mu, NULL) != 0) {
        free(st);
        return NULL;
    }
    pthread_condattr_t attr;
    if (pthread_condattr_init(&attr) != 0) {
        pthread_mutex_destroy(&st->mu);
        free(st);
        return NULL;
    }
#if !defined(__APPLE__)
    pthread_condattr_setclock(&attr, CLOCK_MONOTONIC);
#endif
    int rc = pthread_cond_init(&st->cv, &attr);
    pthread_condattr_destroy(&attr);
    if (rc != 0) {
        pthread_mutex_destroy(&st->mu);
        free(st);
        return NULL;
    }
    return st;
}

void un_wait_free(UnWaitState* st) {
    if (st == NULL) return;
    pthread_cond_destroy(&st->cv);
    pthread_mutex_destroy(&st->mu);
    free(st);
}

void un_wait_set_drain_cb(UnWaitState* st, un_drain_fn cb, void* ctx) {
    pthread_mutex_lock(&st->mu);
    st->drain_cb = cb;
    st->drain_ctx = ctx;
    pthread_mutex_unlock(&st->mu);
}

void un_wait_set_timer_cb(
    UnWaitState* st,
    un_timer_next_fn next_fn,
    un_timer_tick_fn tick_fn,
    void* ctx
) {
    if (st == NULL) return;
    pthread_mutex_lock(&st->mu);
    st->timer_next_cb = next_fn;
    st->timer_tick_cb = tick_fn;
    st->timer_ctx = ctx;
    st->timer_gen++;
    pthread_cond_signal(&st->cv);
    pthread_mutex_unlock(&st->mu);
}

void un_wait_post_timer_update(UnWaitState* st) {
    if (st == NULL) return;
    pthread_mutex_lock(&st->mu);
    st->timer_gen++;
    pthread_cond_signal(&st->cv);
    pthread_mutex_unlock(&st->mu);
}

void un_wait_post_io(UnWaitState* st) {
    pthread_mutex_lock(&st->mu);
    st->pending_io++;
    pthread_cond_signal(&st->cv);
    pthread_mutex_unlock(&st->mu);
}

void un_wait_post_wakeup(UnWaitState* st) {
    pthread_mutex_lock(&st->mu);
    st->pending_wakeup++;
    pthread_cond_signal(&st->cv);
    pthread_mutex_unlock(&st->mu);
}

void un_wait_post_input(UnWaitState* st) {
    pthread_mutex_lock(&st->mu);
    st->pending_input++;
    pthread_cond_signal(&st->cv);
    pthread_mutex_unlock(&st->mu);
}

void un_wait_set_stdin_queued(UnWaitState* st, size_t bytes) {
    pthread_mutex_lock(&st->mu);
    st->stdin_queued = bytes;
    if (bytes > 0) {
        pthread_cond_signal(&st->cv);
    }
    pthread_mutex_unlock(&st->mu);
}

void un_wait_request_end(UnWaitState* st, int reason) {
    if (st == NULL) return;
    pthread_mutex_lock(&st->mu);
    if (!st->ending) {
        st->ending = 1;
        st->end_reason = reason;
    }
    pthread_cond_broadcast(&st->cv);
    pthread_mutex_unlock(&st->mu);
}

static void transfer_end(int reason, uint32_t exit_code) __attribute__((noreturn));
static void transfer_end(int reason, uint32_t exit_code) {
    if (reason == UN_PROC_EXIT) {
        un_proc_exit_transfer(exit_code);
    }
    un_host_end(reason);
}

void un_wait_safe_point(UnWaitState* st) {
    if (st == NULL) return;
    pthread_mutex_lock(&st->mu);
    if (st->ending) {
        int reason = st->end_reason;
        uint32_t code = st->exit_code;
        pthread_mutex_unlock(&st->mu);
        transfer_end(reason, code);
    }
    pthread_mutex_unlock(&st->mu);
}

UnWaitStats un_wait_stats(UnWaitState* st) {
    pthread_mutex_lock(&st->mu);
    UnWaitStats s = st->stats;
    pthread_mutex_unlock(&st->mu);
    return s;
}

void un_wait_current(UnWaitState* st, UnWaitRecord* out) {
    if (out == NULL) return;
    memset(out, 0, sizeof *out);
    if (st == NULL) return;
    pthread_mutex_lock(&st->mu);
    *out = st->current_wait;
    pthread_mutex_unlock(&st->mu);
}

int un_wait_watch(UnWaitState* st, uint64_t id) {
    if (st == NULL || id == 0) return -1;
    pthread_mutex_lock(&st->mu);
    if (st->current_wait.id != id) {
        pthread_mutex_unlock(&st->mu);
        return -1;
    }
    st->watch_id = id;
    st->watch_done = 0;
    memset(&st->watched_wait, 0, sizeof st->watched_wait);
    pthread_mutex_unlock(&st->mu);
    return 0;
}

int un_wait_watched(UnWaitState* st, uint64_t id, UnWaitRecord* out) {
    if (st == NULL || id == 0) return 0;
    pthread_mutex_lock(&st->mu);
    int ready = (st->watch_id == id && st->watch_done);
    if (ready && out != NULL) {
        *out = st->watched_wait;
    }
    pthread_mutex_unlock(&st->mu);
    return ready;
}

static void finish_wait(UnWaitState* st, uint64_t wid, UnWakeCause cause) {
    uint64_t ended = un_monotonic_ns();
    if (st->watch_id == wid) {
        st->watched_wait = st->current_wait;
        st->watched_wait.ended_ns = ended;
        st->watched_wait.cause = cause;
        st->watch_done = 1;
    }
    st->current_wait.id = 0;
}

int un_wait_has_exited(UnWaitState* st) {
    pthread_mutex_lock(&st->mu);
    int e = st->exited;
    pthread_mutex_unlock(&st->mu);
    return e;
}

uint32_t un_wait_exit_code(UnWaitState* st) {
    pthread_mutex_lock(&st->mu);
    uint32_t c = st->exit_code;
    pthread_mutex_unlock(&st->mu);
    return c;
}

static size_t eval_ready(
    const ParsedSub* subs,
    size_t nsubs,
    size_t stdin_queued,
    ReadyEvent* out
) {
    size_t count = 0;
    for (size_t i = 0; i < nsubs; i++) {
        const ParsedSub* s = &subs[i];
        ReadyEvent ev = {s->userdata, UN_WASI_ESUCCESS, s->tag, 0};
        if (s->tag == UN_WASI_EVENTTYPE_CLOCK) {
            if (clock_now_ns(s->clock_id) >= s->deadline_ns) {
                out[count++] = ev;
            }
            continue;
        }
        if (s->tag == UN_WASI_EVENTTYPE_FD_READ) {
            /* Hard-coded standard fds until task 4.1 ports the full WASI fd
             * table (regular files report remaining bytes; dirs return EBADF). */
            if (s->fd == 0) {
                if (stdin_queued == 0) continue;
                ev.nbytes = (uint64_t)stdin_queued;
            } else {
                ev.error = UN_WASI_EBADF;
            }
            out[count++] = ev;
            continue;
        }
        if (s->tag == UN_WASI_EVENTTYPE_FD_WRITE) {
            if (s->fd == 1 || s->fd == 2) {
                ev.error = UN_WASI_ESUCCESS;
            } else {
                ev.error = UN_WASI_EBADF;
            }
            out[count++] = ev;
            continue;
        }
        ev.error = UN_WASI_EBADF;
        out[count++] = ev;
    }
    return count;
}

static void write_events(
    uint8_t* mem,
    uint32_t out_off,
    uint32_t nevents_off,
    const ReadyEvent* events,
    size_t count
) {
    for (size_t i = 0; i < count; i++) {
        uint8_t* dst = mem + out_off + EV_SIZE * i;
        memset(dst, 0, EV_SIZE);
        write_u64_le(dst, events[i].userdata);
        write_u16_le(dst + 8, events[i].error);
        dst[10] = events[i].type;
        write_u64_le(dst + 16, events[i].nbytes);
    }
    write_u32_le(mem + nevents_off, (uint32_t)count);
}

static int range_ok(size_t mem_size, uint32_t off, size_t len) {
    return (size_t)off <= mem_size && len <= mem_size - (size_t)off;
}

/* Queries and fires a due host timer outside st->mu so a guest repeatedly
 * polling already-ready clocks cannot starve host timers (e.g. vsock). */
static int run_due_host_timers(UnWaitState* st) {
    pthread_mutex_lock(&st->mu);
    un_timer_next_fn tnext = st->timer_next_cb;
    un_timer_tick_fn ttick = st->timer_tick_cb;
    void* tctx = st->timer_ctx;
    pthread_mutex_unlock(&st->mu);
    if (tnext == NULL || ttick == NULL) return 0;

    uint64_t next_ns = tnext(tctx);
    if (next_ns == UINT64_MAX) return 0;
    uint64_t now = un_monotonic_ns();
    if (now < next_ns) return 0;
    return ttick(tctx, now) != 0 ? 1 : 0;
}

uint32_t un_poll_oneoff(
    UnWaitState* st,
    uint8_t* mem,
    size_t mem_size,
    uint32_t inp,
    uint32_t out,
    uint32_t nsubs,
    uint32_t nevents
) {
    if (st == NULL) return UN_WASI_EINVAL;

    pthread_mutex_lock(&st->mu);
    if (st->ending) {
        int reason = st->end_reason;
        uint32_t code = st->exit_code;
        pthread_mutex_unlock(&st->mu);
        transfer_end(reason, code);
    }
    size_t stdin_q = st->stdin_queued;
    pthread_mutex_unlock(&st->mu);

    if (nsubs == 0) return UN_WASI_EINVAL;
    if (mem == NULL) return UN_WASI_EFAULT;
    if (nsubs > mem_size / SUB_SIZE || nsubs > mem_size / EV_SIZE) return UN_WASI_EFAULT;
    if (!range_ok(mem_size, inp, (size_t)nsubs * SUB_SIZE)
        || !range_ok(mem_size, out, (size_t)nsubs * EV_SIZE)
        || !range_ok(mem_size, nevents, 4)) {
        return UN_WASI_EFAULT;
    }

    ParsedSub stack_subs[STACK_SUBS_CAP];
    ReadyEvent stack_evs[STACK_SUBS_CAP];
    ParsedSub* subs = stack_subs;
    ReadyEvent* evs = stack_evs;
    if (nsubs > STACK_SUBS_CAP) {
        subs = malloc((size_t)nsubs * sizeof *subs);
        evs = malloc((size_t)nsubs * sizeof *evs);
        if (subs == NULL || evs == NULL) {
            free(subs == stack_subs ? NULL : subs);
            free(evs == stack_evs ? NULL : evs);
            return UN_WASI_EINVAL;
        }
    }

    for (uint32_t i = 0; i < nsubs; i++) {
        const uint8_t* p = mem + inp + (size_t)i * SUB_SIZE;
        ParsedSub* s = &subs[i];
        memset(s, 0, sizeof *s);
        s->userdata = read_u64_le(p);
        s->tag = p[8];
        if (s->tag == UN_WASI_EVENTTYPE_CLOCK) {
            s->clock_id = read_u32_le(p + 16);
            uint64_t timeout = read_u64_le(p + 24);
            uint16_t flags = read_u16_le(p + 40);
            if (flags & UN_WASI_SUBCLOCK_ABSTIME) {
                s->deadline_ns = timeout;
            } else {
                uint64_t now = clock_now_ns(s->clock_id);
                s->deadline_ns = (UINT64_MAX - now < timeout) ? UINT64_MAX : now + timeout;
            }
        } else {
            s->fd = read_u32_le(p + 16);
        }
    }

    /* Run any already-due host timer BEFORE the fast path so a guest polling
     * 0-timeout / already-expired clocks cannot starve host timers. */
    int fast_fired = run_due_host_timers(st);
    if (fast_fired) {
        pthread_mutex_lock(&st->mu);
        st->stats.io_drained++;
        un_drain_fn fcb = st->drain_cb;
        void* fctx = st->drain_ctx;
        stdin_q = st->stdin_queued;
        pthread_mutex_unlock(&st->mu);
        if (fcb != NULL) fcb(fctx);
    }

    /* Fast path: if any subscription is already ready, return at once. */
    size_t ready_n = eval_ready(subs, nsubs, stdin_q, evs);
    if (ready_n > 0) {
        write_events(mem, out, nevents, evs, ready_n);
        if (subs != stack_subs) free(subs);
        if (evs != stack_evs) free(evs);
        return UN_WASI_ESUCCESS;
    }

    /* If the fast-path host timer fired and queued work for the guest, return
     * immediately as UN_WAKE_IO instead of blocking until a long guest clock. */
    if (fast_fired) {
        uint64_t now_fast = un_monotonic_ns();
        pthread_mutex_lock(&st->mu);
        if (st->ending) {
            int reason = st->end_reason;
            uint32_t code = st->exit_code;
            pthread_mutex_unlock(&st->mu);
            if (subs != stack_subs) free(subs);
            if (evs != stack_evs) free(evs);
            transfer_end(reason, code);
        }
        st->stats.idles++;
        uint64_t wid = ++st->next_wait_id;
        st->current_wait.id = wid;
        st->current_wait.deadline_ns = UINT64_MAX;
        st->current_wait.started_ns = now_fast;
        st->current_wait.ended_ns = 0;
        st->current_wait.cause = UN_WAKE_NONE;
        finish_wait(st, wid, UN_WAKE_IO);
        stdin_q = st->stdin_queued;
        pthread_mutex_unlock(&st->mu);

        ready_n = eval_ready(subs, nsubs, stdin_q, evs);
        write_events(mem, out, nevents, evs, ready_n);
        if (subs != stack_subs) free(subs);
        if (evs != stack_evs) free(evs);
        return UN_WASI_ESUCCESS;
    }

    /* Compute earliest monotonic deadline across clock subscriptions for
     * wait observation. */
    uint64_t obs_started = un_monotonic_ns();
    uint64_t obs_deadline = UINT64_MAX;
    for (uint32_t i = 0; i < nsubs; i++) {
        if (subs[i].tag != UN_WASI_EVENTTYPE_CLOCK) continue;
        uint64_t d;
        if (subs[i].clock_id == UN_WASI_CLOCK_REALTIME) {
            uint64_t rnow = un_realtime_ns();
            uint64_t rem = subs[i].deadline_ns > rnow ? subs[i].deadline_ns - rnow : 0;
            d = (UINT64_MAX - obs_started < rem) ? UINT64_MAX : obs_started + rem;
        } else {
            d = subs[i].deadline_ns;
        }
        if (d < obs_deadline) obs_deadline = d;
    }

    /* Block on the condition variable until the earliest clock deadline,
     * an I/O completion, a host wakeup, stdin arrival, or guest exit. */
    pthread_mutex_lock(&st->mu);
    st->stats.idles++;
    uint64_t wid = ++st->next_wait_id;
    st->current_wait.id = wid;
    st->current_wait.deadline_ns = obs_deadline;
    st->current_wait.started_ns = obs_started;
    st->current_wait.ended_ns = 0;
    st->current_wait.cause = UN_WAKE_NONE;
    for (;;) {
        if (st->ending) {
            int reason = st->end_reason;
            uint32_t code = st->exit_code;
            finish_wait(st, wid, UN_WAKE_STOP);
            pthread_mutex_unlock(&st->mu);
            if (subs != stack_subs) free(subs);
            if (evs != stack_evs) free(evs);
            transfer_end(reason, code);
        }
        if (st->pending_input > 0 || st->pending_io > 0 || st->pending_wakeup > 0) {
            /* Priority when multiple wake sources are pending: INPUT > HOST > IO. */
            UnWakeCause cause = st->pending_input > 0 ? UN_WAKE_HOST_INPUT
                              : st->pending_wakeup > 0 ? UN_WAKE_HOST
                                                       : UN_WAKE_IO;
            st->stats.io_drained += st->pending_io;
            st->stats.wakeups_drained += st->pending_wakeup + st->pending_input;
            st->pending_io = 0;
            st->pending_wakeup = 0;
            st->pending_input = 0;
            stdin_q = st->stdin_queued;
            finish_wait(st, wid, cause);
            break;
        }
        /* Query and tick due host timer OUTSIDE st->mu BEFORE eval_ready so
         * equal guest/host deadlines and ready clocks cannot starve ticks,
         * while preserving lock order (vsock->mu -> wait->mu). */
        stdin_q = st->stdin_queued;
        uint64_t host_deadline = UINT64_MAX;
        un_timer_next_fn tnext = st->timer_next_cb;
        un_timer_tick_fn ttick = st->timer_tick_cb;
        void* tctx = st->timer_ctx;
        if (tnext != NULL) {
            uint64_t gen = st->timer_gen;
            pthread_mutex_unlock(&st->mu);
            host_deadline = tnext(tctx);
            pthread_mutex_lock(&st->mu);
            if (st->ending
                || st->pending_input > 0
                || st->pending_io > 0
                || st->pending_wakeup > 0
                || st->timer_gen != gen
                || (st->stdin_queued > 0 && st->stdin_queued != stdin_q)) {
                continue;
            }
        }

        uint64_t host_rem_ns = UINT64_MAX;
        if (host_deadline != UINT64_MAX) {
            uint64_t mono_now = un_monotonic_ns();
            if (mono_now >= host_deadline) {
                int fired = 0;
                if (ttick != NULL) {
                    pthread_mutex_unlock(&st->mu);
                    fired = ttick(tctx, mono_now);
                    pthread_mutex_lock(&st->mu);
                }
                if (fired != 0) {
                    if (st->ending || st->pending_input > 0 || st->pending_wakeup > 0) {
                        continue;
                    }
                    st->stats.io_drained++;
                    stdin_q = st->stdin_queued;
                    finish_wait(st, wid, UN_WAKE_IO);
                    break;
                }
                /* tick did not enqueue work: re-query next_ns on the next
                 * iteration so another connection's later timer is not lost
                 * (and an equal ready clock still returns via eval_ready). */
                continue;
            } else {
                host_rem_ns = host_deadline - mono_now;
            }
        }

        stdin_q = st->stdin_queued;
        size_t rn = eval_ready(subs, nsubs, stdin_q, evs);
        if (rn > 0) {
            UnWakeCause cause = UN_WAKE_DEADLINE;
            for (size_t i = 0; i < rn; i++) {
                if (evs[i].type == UN_WASI_EVENTTYPE_FD_READ) {
                    cause = UN_WAKE_HOST_INPUT;
                    break;
                }
            }
            finish_wait(st, wid, cause);
            break;
        }

        int has_clock = 0;
        uint64_t guest_rem_ns = UINT64_MAX;
        for (uint32_t i = 0; i < nsubs; i++) {
            if (subs[i].tag == UN_WASI_EVENTTYPE_CLOCK) {
                has_clock = 1;
                uint64_t now = clock_now_ns(subs[i].clock_id);
                uint64_t rem = subs[i].deadline_ns > now ? subs[i].deadline_ns - now : 0;
                if (rem < guest_rem_ns) guest_rem_ns = rem;
            }
        }

        if (has_clock && guest_rem_ns == 0) {
            finish_wait(st, wid, UN_WAKE_DEADLINE);
            break;
        }

        uint64_t min_wait_ns = guest_rem_ns < host_rem_ns ? guest_rem_ns : host_rem_ns;
        if (min_wait_ns != UINT64_MAX) {
            /* Cap each wait slice to 1 hour so huge WASI timeouts (e.g.
             * UINT64_MAX) never overflow timespec.tv_sec. */
            const uint64_t MAX_SLICE_NS = 3600ULL * NS_PER_SEC;
            uint64_t slice_ns = min_wait_ns > MAX_SLICE_NS ? MAX_SLICE_NS : min_wait_ns;
#if defined(__APPLE__)
            struct timespec rel;
            rel.tv_sec = (time_t)(slice_ns / NS_PER_SEC);
            rel.tv_nsec = (long)(slice_ns % NS_PER_SEC);
            (void)pthread_cond_timedwait_relative_np(&st->cv, &st->mu, &rel);
#else
            uint64_t now_wait = un_monotonic_ns();
            uint64_t target = (UINT64_MAX - now_wait < slice_ns) ? UINT64_MAX : now_wait + slice_ns;
            struct timespec abs_ts;
            abs_ts.tv_sec = (time_t)(target / NS_PER_SEC);
            abs_ts.tv_nsec = (long)(target % NS_PER_SEC);
            (void)pthread_cond_timedwait(&st->cv, &st->mu, &abs_ts);
#endif
        } else {
            pthread_cond_wait(&st->cv, &st->mu);
        }
    }
    un_drain_fn cb = st->drain_cb;
    void* cb_ctx = st->drain_ctx;
    pthread_mutex_unlock(&st->mu);

    if (cb != NULL) {
        cb(cb_ctx);
    }

    /* Re-check guest ending after wake/drain, matching JS host done(). */
    pthread_mutex_lock(&st->mu);
    if (st->ending) {
        int reason = st->end_reason;
        uint32_t code = st->exit_code;
        pthread_mutex_unlock(&st->mu);
        if (subs != stack_subs) free(subs);
        if (evs != stack_evs) free(evs);
        transfer_end(reason, code);
    }
    stdin_q = st->stdin_queued;
    pthread_mutex_unlock(&st->mu);

    ready_n = eval_ready(subs, nsubs, stdin_q, evs);
    write_events(mem, out, nevents, evs, ready_n);
    if (subs != stack_subs) free(subs);
    if (evs != stack_evs) free(evs);
    return UN_WASI_ESUCCESS;
}

uint32_t un_sched_yield(UnWaitState* st) {
    if (st == NULL) return UN_WASI_EINVAL;
    pthread_mutex_lock(&st->mu);
    if (st->ending) {
        int reason = st->end_reason;
        uint32_t code = st->exit_code;
        pthread_mutex_unlock(&st->mu);
        transfer_end(reason, code);
    }
    st->stats.yields++;
    st->stats.io_drained += st->pending_io;
    st->stats.wakeups_drained += st->pending_wakeup + st->pending_input;
    st->pending_io = 0;
    st->pending_wakeup = 0;
    st->pending_input = 0;
    un_drain_fn cb = st->drain_cb;
    void* cb_ctx = st->drain_ctx;
    pthread_mutex_unlock(&st->mu);

    if (cb != NULL) {
        cb(cb_ctx);
    }

    pthread_mutex_lock(&st->mu);
    if (st->ending) {
        int reason = st->end_reason;
        uint32_t code = st->exit_code;
        pthread_mutex_unlock(&st->mu);
        transfer_end(reason, code);
    }
    pthread_mutex_unlock(&st->mu);
    return UN_WASI_ESUCCESS;
}

void un_proc_exit(UnWaitState* st, uint32_t code) {
    if (st != NULL) {
        pthread_mutex_lock(&st->mu);
        st->exited = 1;
        st->exit_code = code;
        if (!st->ending) {
            st->ending = 1;
            st->end_reason = UN_PROC_EXIT;
        }
        pthread_cond_broadcast(&st->cv);
        pthread_mutex_unlock(&st->mu);
    }
    un_proc_exit_transfer(code);
}

typedef struct {
    UnWaitState* st;
    uint32_t code;
    int* after_reached;
} GuardedExitArg;

static int guarded_exit_entry(void* arg) {
    GuardedExitArg* a = arg;
    un_proc_exit(a->st, a->code);
    /* Unreachable: un_proc_exit transfers to root and never returns. */
    if (a->after_reached != NULL) *a->after_reached = 1;
    return UN_OK;
}

int un_test_guarded_proc_exit(UnWaitState* st, uint32_t code, int* after_reached) {
    if (after_reached != NULL) *after_reached = 0;
    GuardedExitArg a = {st, code, after_reached};
    return un_call_guarded(guarded_exit_entry, &a);
}

typedef struct {
    UnWaitState* st;
    uint8_t* mem;
    size_t mem_size;
    uint32_t inp, out, nsubs, nevents;
    uint32_t* wasi_rc;
    int* after_reached;
} GuardedPollArg;

static int guarded_poll_entry(void* arg) {
    GuardedPollArg* a = arg;
    uint32_t rc = un_poll_oneoff(a->st, a->mem, a->mem_size, a->inp, a->out, a->nsubs, a->nevents);
    if (a->wasi_rc != NULL) *a->wasi_rc = rc;
    if (a->after_reached != NULL) *a->after_reached = 1;
    return UN_OK;
}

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
) {
    if (after_reached != NULL) *after_reached = 0;
    GuardedPollArg a = {st, mem, mem_size, inp, out, nsubs, nevents, wasi_rc, after_reached};
    return un_call_guarded(guarded_poll_entry, &a);
}

typedef struct {
    UnWaitState* st;
    uint32_t* wasi_rc;
    int* after_reached;
} GuardedYieldArg;

static int guarded_yield_entry(void* arg) {
    GuardedYieldArg* a = arg;
    uint32_t rc = un_sched_yield(a->st);
    if (a->wasi_rc != NULL) *a->wasi_rc = rc;
    if (a->after_reached != NULL) *a->after_reached = 1;
    return UN_OK;
}

int un_test_guarded_sched_yield(UnWaitState* st, uint32_t* wasi_rc, int* after_reached) {
    if (after_reached != NULL) *after_reached = 0;
    GuardedYieldArg a = {st, wasi_rc, after_reached};
    return un_call_guarded(guarded_yield_entry, &a);
}
