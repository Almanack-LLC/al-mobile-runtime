/* A fake kernel for the task-switching tests (task 3.2, and the fiber part
 * of task 2.3), driven by tests/guest.rs. Each scenario is a boot function
 * and a ret_from_fork that call the imports the way the kernel does. Not
 * part of the guest-facing host. */
#include <errno.h>
#include <stdint.h>
#include <stdlib.h>
#include <sys/mman.h>

#include "un_guest.h"
#include "un_host.h"
#include "w2c2_base.h"

typedef struct UnSmoke UnSmoke;
uintptr_t* un_smoke_limit_slot(UnSmoke* s);
uint32_t un_smoke_recurse_unguarded(UnSmoke* s, uint32_t x);
size_t un_platform_page_size(void);

enum { LOG_MAX = 64 };
static UnGuest* G;
static int SCEN;
static uint64_t LOG[LOG_MAX];
static size_t NLOG;
static UnSmoke* SMOKE;
static uintptr_t DUMMY_LIMIT;
static uintptr_t SAVED_ADDR;
static int FORKS;
static int REUSED;

/* Task 2.4: the Rust boundary (src/boundary.rs). */
UnRsStatus un_rs_test_import(uint64_t x);
uint64_t un_rs_test_park_from_rust(uint64_t prev, uint64_t next);
enum { BT_MAX = 64 };
static uintptr_t BT[BT_MAX];
static size_t NBT;
static int BT_COMPLETE;

/* An import in the shape every Rust-backed import has (design D2). */
static __attribute__((noinline)) uint64_t import_via_rust(uint64_t x) {
    return un_rs_finish(un_rs_test_import(x));
}

static void logv(uint64_t v) {
    if (NLOG < LOG_MAX) LOG[NLOG++] = v;
}

static uint64_t sw(uint64_t prev, uint64_t next, int is_new, int prev_dead) {
    return un_wasm_switch_to(G, prev, next, (uint32_t)is_new, (uint32_t)prev_dead);
}

/* Called from Rust by the negative control, only while scenario 14 runs. */
uint64_t un_guest_test_switch(uint64_t prev, uint64_t next) {
    if (G == NULL || SCEN != 14) abort();
    return sw(prev, next, 0, 0);
}

static int unmapped(uintptr_t addr) {
    size_t page = un_platform_page_size();
    return msync((void*)(addr & ~(page - 1)), page, MS_ASYNC) == -1 && errno == ENOMEM;
}

/* Recurses in C `depth` times, then parks the task (task 2.3). */
static __attribute__((noinline)) uint64_t deep_park(int depth, uint64_t self, uint64_t to) {
    volatile char pad[256];
    pad[0] = (char)depth;
    if (depth > 0) return deep_park(depth - 1, self, to) + (uint64_t)pad[0];
    return sw(self, to, 0, 0);
}

/* Task 2.3: a generated-style function (it has the entry check) with a
 * 6 KiB frame that recurses, so at the threshold both the caller and the
 * callee have large frames. */
static wasmModuleInstance BIG_INSTANCE;
static uintptr_t BIG_MIN_SP = UINTPTR_MAX, BIG_LIMIT;
static uint32_t BIG_DEPTH;

static __attribute__((noinline)) uint64_t big_frame(wasmModuleInstance* instance, uint32_t depth) {
    W2C2_FUNCTION_ENTRY
    volatile uint8_t buf[6144];
    buf[0] = (uint8_t)depth;
    buf[sizeof buf - 1] = (uint8_t)depth;
    if ((uintptr_t)buf < BIG_MIN_SP) BIG_MIN_SP = (uintptr_t)buf;
    if (BIG_LIMIT == 0) BIG_LIMIT = instance->stackLimit;
    BIG_DEPTH = depth;
    return big_frame(instance, depth + 1) + buf[100];
}

static void boot(void* ctx) {
    (void)ctx;
    uint64_t r;
    switch (SCEN) {
    case 1: /* a new task starts in ret_from_fork(prev, next) */
        logv(100);
        r = sw(1, 2, 1, 0);
        logv(r);
        logv(un_guest_live_fibers(G));
        return;
    case 2: /* a resumed task's switch returns prev */
        r = sw(1, 2, 1, 0);
        logv(r);
        r = sw(1, 2, 0, 0);
        logv(r);
        return;
    case 3: /* a dead task is freed before further guest work, never resumed */
        r = sw(1, 2, 1, 0);
        logv(r);
        logv(un_guest_live_fibers(G));
        logv(un_guest_parked_tasks(G));
        logv(unmapped(SAVED_ADDR));
        sw(1, 2, 0, 0); /* ends the guest: task 2 is gone */
        return;
    case 4: /* a new task replaces a stale parked fiber with the same ID */
        sw(1, 2, 1, 0);
        logv(un_guest_live_fibers(G));
        sw(1, 2, 1, 0);
        logv(un_guest_parked_tasks(G));
        /* The old stack was unmapped, but the new task's stack is mapped
         * right after and usually reuses the range, so its mapping state
         * proves nothing. The live count and the absence of 0xBAD do. */
        logv(REUSED ? 0xEE : (uint64_t)unmapped(SAVED_ADDR));
        return;
    case 5: /* an unknown task ends the guest */
        sw(1, 99, 0, 0);
        logv(0xBAD);
        return;
    case 6: /* a switch while the guest is ending goes to the root */
        sw(1, 2, 1, 0);
        logv(0xBAD);
        return;
    case 7: /* ret_from_fork returning ends the guest */
        sw(1, 2, 1, 0);
        logv(0xBAD);
        return;
    case 8: /* wasm_stack_drop frees a parked task */
        sw(1, 2, 1, 0);
        logv(un_guest_parked_tasks(G));
        un_wasm_stack_drop(G, 2);
        logv(un_guest_parked_tasks(G));
        logv(un_guest_live_fibers(G));
        logv(unmapped(SAVED_ADDR));
        return;
    case 9: /* one task parked deep, another exhausts its stack (2.3) */
        sw(1, 2, 1, 0);
        logv(1);
        sw(1, 3, 1, 0);
        logv(0xBAD);
        return;
    case 11: /* large frames at the threshold (2.3) */
        big_frame(&BIG_INSTANCE, 0);
        logv(0xBAD);
        return;
    case 12: { /* tombstones never fill the parked-task map */
        size_t over_half = 0, max_cap = 0;
        for (uint64_t id = 2; id < 100002; id++) {
            sw(1, id, 1, 0);           /* task id parks itself, boot resumes */
            un_wasm_stack_drop(G, id); /* leaves a tombstone */
            size_t cap = un_guest_map_capacity(G), used = un_guest_map_used(G);
            if (cap > max_cap) max_cap = cap;
            if (used * 2 > cap) over_half = 1;
        }
        logv(over_half); /* 1 if live entries + tombstones ever exceeded half the table */
        logv(max_cap);
        logv(un_guest_live_fibers(G));
        return;
    }
    case 13: /* 2.4: after a Rust import returned, task 2 parks: walk its frames */
        sw(1, 2, 1, 0);
        NBT = un_guest_task_backtrace(G, 2, BT, BT_MAX, &BT_COMPLETE);
        logv(NBT > 0);
        return;
    case 14: /* 2.4 negative control: task 2 parks from inside Rust */
        sw(1, 2, 1, 0);
        NBT = un_guest_task_backtrace(G, 2, BT, BT_MAX, &BT_COMPLETE);
        logv(NBT > 0);
        /* Resume task 2 so its Rust frames return before its fiber is
         * freed; it then dies from C and its fiber is freed later. */
        logv(sw(1, 2, 0, 0));
        logv(un_guest_live_fibers(G));
        return;
    case 15: /* 2.4: a Rust import panics on a task fiber */
        sw(1, 2, 1, 0);
        logv(0xBAD);
        return;
    case 10: /* 10,000 round trips through wasm_switch_to */
        sw(1, 2, 1, 0);
        for (int i = 0; i < 10000; i++) {
            r = sw(1, 2, 0, 0);
            if (r != 2) {
                logv(0xBAD);
                return;
            }
        }
        logv(10000);
        return;
    }
}

static void ret_from_fork(void* ctx, uint64_t prev, uint64_t next) {
    (void)ctx;
    volatile int local = 0;
    switch (SCEN) {
    case 1:
        logv(prev);
        logv(next);
        sw(2, 1, 0, 0);
        logv(0xBAD); /* the guest ends while task 2 is parked */
        return;
    case 2:
        if (next == 2) {
            logv(0x2000 | prev);
            uint64_t r = sw(2, 3, 1, 0);
            logv(r);
            sw(2, 1, 0, 0);
        } else {
            logv(0x3000 | prev);
            sw(3, 1, 0, 0);
        }
        logv(0xBAD);
        return;
    case 3:
        SAVED_ADDR = (uintptr_t)&local;
        logv(un_guest_live_fibers(G));
        sw(2, 1, 0, 1); /* task 2 dies */
        logv(0xBAD);
        return;
    case 4: {
        if (++FORKS == 1) {
            SAVED_ADDR = (uintptr_t)&local;
            logv(0xA1);
            sw(2, 1, 0, 0);
            logv(0xBAD); /* the stale fiber must never run again */
        } else {
            logv(0xA2);
            /* Both locals sit near the top of their stacks: if the new
             * stack took over the old range, they are within a page. */
            uintptr_t now = (uintptr_t)&local;
            REUSED = (now > SAVED_ADDR ? now - SAVED_ADDR : SAVED_ADDR - now) < 4096;
            logv(un_guest_live_fibers(G));
            sw(2, 1, 0, 0);
        }
        return;
    }
    case 6:
        un_guest_request_end(G, 77);
        logv(1);
        sw(2, 1, 0, 0);
        logv(0xBAD);
        return;
    case 7:
        return;
    case 8:
        SAVED_ADDR = (uintptr_t)&local;
        sw(2, 1, 0, 0);
        logv(0xBAD);
        return;
    case 9:
        if (next == 2) {
            deep_park(2000, 2, 1); /* about 600 KiB of C frames */
        } else {
            logv(3);
            un_smoke_recurse_unguarded(SMOKE, 1);
        }
        logv(0xBAD);
        return;
    case 10:
        for (;;) sw(2, 1, 0, 0);
    case 12:
        sw(next, 1, 0, 0);
        logv(0xBAD);
        return;
    case 13:
        logv(import_via_rust(41)); /* Rust ran and returned: 42 */
        sw(2, 1, 0, 0);
        logv(0xBAD);
        return;
    case 14:
        logv(0x1400 | un_rs_test_park_from_rust(2, 1)); /* Rust returned: prev = 1 */
        sw(2, 1, 0, 1); /* task 2 dies, from C */
        logv(0xBAD);
        return;
    case 15:
        logv(import_via_rust(1)); /* 2 */
        import_via_rust(13);      /* panics: the guest ends */
        logv(0xBAD);
        return;
    }
}

/* Runs scenario `scen`. Returns the run's reason; fills `log` (up to `n`)
 * and `*nlog`; `*live` is the fibers still alive after the run. `smoke`
 * is only used by scenario 9. */
int un_guest_test_run(int scen, UnSmoke* smoke, size_t stack_size, size_t headroom, uint64_t* log, size_t n,
                      size_t* nlog, size_t* live, const char** message) {
    SCEN = scen;
    NLOG = 0;
    NBT = 0;
    BT_COMPLETE = 0;
    SAVED_ADDR = 0;
    FORKS = 0;
    REUSED = 0;
    SMOKE = smoke;
    BIG_MIN_SP = UINTPTR_MAX;
    BIG_LIMIT = 0;
    BIG_DEPTH = 0;
    uintptr_t* slot = smoke ? un_smoke_limit_slot(smoke) : scen == 11 ? &BIG_INSTANCE.stackLimit : &DUMMY_LIMIT;
    G = un_guest_new(stack_size, headroom, slot, ret_from_fork, NULL);
    if (G == NULL) return -1;
    int reason = un_guest_run(G, boot, NULL);
    *live = un_guest_live_fibers(G);
    *message = un_guest_message(G);
    un_guest_free(G);
    G = NULL;
    if (scen == 11) {
        /* depth reached, and how far above the guard page the lowest frame
         * stayed (the guard page is just below limit - headroom). */
        logv(BIG_DEPTH);
        logv(BIG_MIN_SP - (BIG_LIMIT - headroom));
    }
    for (size_t i = 0; i < NLOG && i < n; i++) log[i] = LOG[i];
    *nlog = NLOG;
    return reason;
}

/* The frames captured by scenarios 13 and 14; `*complete` as in
 * un_fiber_backtrace. */
size_t un_guest_test_backtrace(uintptr_t* out, size_t max, int* complete) {
    *complete = BT_COMPLETE && NBT <= max;
    size_t n = NBT < max ? NBT : max;
    for (size_t i = 0; i < n; i++) out[i] = BT[i];
    return n;
}

/* A Rust import under a guarded call on one stack (G1 style). */
static int guarded_import(void* arg) {
    uint64_t* io = arg;
    io[1] = import_via_rust(io[0]);
    return UN_OK;
}

/* Returns the run's reason; *value is the import's result when it returns. */
int un_guest_test_guarded_import(uint64_t x, uint64_t* value) {
    uint64_t io[2] = {x, 0};
    int r = un_call_guarded(guarded_import, io);
    *value = io[1];
    return r;
}
