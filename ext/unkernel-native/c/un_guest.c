/* A guest run on fibers and the task-switching imports (design D3, task
 * 3.2). Follows the pinned JS host (core.mjs, wasm_switch_to):
 *
 *   if (k.result) return stackDropped();
 *   parked = prevDead ? stackDropped() : park(prev);
 *   if (isNew) { dropStack(next); start ret_from_fork(prev, next); }
 *   else { resume = resumers.get(next); if (!resume) fatal(...); resume(prev); }
 *   return parked;
 *
 * A dropped stack is never resumed: here its fiber is freed. A dead stack
 * cannot free itself while it runs, so it goes on a pending-free list that
 * the next fiber to run, or the root, drains before anything else. */
#include "un_guest.h"

#include <stdlib.h>
#include <string.h>

#include "un_fiber.h"
#include "un_host.h"

typedef struct UnTask {
    UnFiber* fiber;
    uintptr_t limit;          /* stack limit written to the kernel instance */
    uint64_t id;              /* task ID while parked */
    uint64_t resume_value;    /* what this fiber's wasm_switch_to returns */
    uint64_t fork_prev;       /* ret_from_fork's prev, for a new task */
    struct UnTask* next_dead; /* pending-free list */
    UnGuest* guest;
} UnTask;

struct UnGuest {
    size_t stack_size, headroom;
    uintptr_t* limit_slot;
    un_ret_from_fork_fn ret_from_fork;
    void* ctx;

    /* Per run. */
    UnFiber* root;
    UnTask* current;
    UnTask* pending;          /* dead fibers waiting to be freed */
    un_boot_fn boot;
    void* boot_ctx;
    int ending, reason;
    const char* message;
    size_t live;

    /* Parked tasks: open addressing, keys are task IDs. `used` counts live
     * entries plus tombstones; a rehash clears tombstones when it gets to
     * half the table, so a miss never scans the whole table. */
    UnTask** slots;
    size_t cap, count, used;
};

static UnTask* const TOMBSTONE = (UnTask*)1;

/* ---- the parked-task map ------------------------------------------- */

static size_t hash(uint64_t id, size_t cap) {
    id ^= id >> 33;
    id *= 0xff51afd7ed558ccdULL;
    id ^= id >> 33;
    return (size_t)id & (cap - 1);
}

static UnTask** map_find(UnGuest* g, uint64_t id) {
    if (g->cap == 0) return NULL;
    for (size_t i = hash(id, g->cap), n = 0; n < g->cap; i = (i + 1) & (g->cap - 1), n++) {
        UnTask* t = g->slots[i];
        if (t == NULL) return NULL;
        if (t != TOMBSTONE && t->id == id) return &g->slots[i];
    }
    return NULL;
}

static UnTask* map_take(UnGuest* g, uint64_t id) {
    UnTask** s = map_find(g, id);
    if (s == NULL) return NULL;
    UnTask* t = *s;
    *s = TOMBSTONE;
    g->count--;
    return t;
}

/* Inserts into a table known to have room; no tombstone check needed. */
static void map_insert(UnGuest* g, UnTask* t) {
    for (size_t i = hash(t->id, g->cap);; i = (i + 1) & (g->cap - 1)) {
        if (g->slots[i] == NULL || g->slots[i] == TOMBSTONE) {
            if (g->slots[i] == NULL) g->used++;
            g->slots[i] = t;
            g->count++;
            return;
        }
    }
}

/* Rebuilds the table without tombstones: twice the size if live entries
 * fill a quarter of it or more, else the same size. */
static int map_rehash(UnGuest* g) {
    size_t old_cap = g->cap;
    UnTask** old = g->slots;
    size_t cap = old_cap == 0 ? 64 : (g->count + 1) * 4 > old_cap ? old_cap * 2 : old_cap;
    UnTask** slots = calloc(cap, sizeof *slots);
    if (slots == NULL) return -1;
    g->slots = slots;
    g->cap = cap;
    g->count = 0;
    g->used = 0;
    for (size_t i = 0; i < old_cap; i++)
        if (old[i] != NULL && old[i] != TOMBSTONE) map_insert(g, old[i]);
    free(old);
    return 0;
}

/* The caller has removed any entry with the same ID. */
static int map_put(UnGuest* g, UnTask* t) {
    if ((g->used + 1) * 2 > g->cap && map_rehash(g) != 0) return -1;
    map_insert(g, t);
    return 0;
}

/* ---- fibers -------------------------------------------------------- */

static void task_free(UnGuest* g, UnTask* t) {
    un_fiber_free(t->fiber);
    free(t);
    g->live--;
}

static void drain_pending(UnGuest* g) {
    while (g->pending != NULL) {
        UnTask* t = g->pending;
        g->pending = t->next_dead;
        task_free(g, t);
    }
}

static UnTask* task_new(UnGuest* g, void (*entry)(void*)) {
    UnTask* t = calloc(1, sizeof *t);
    if (t == NULL) return NULL;
    t->guest = g;
    t->fiber = un_fiber_new(g->stack_size, entry, t);
    if (t->fiber == NULL) {
        free(t);
        return NULL;
    }
    t->limit = un_fiber_stack_lo(t->fiber) + g->headroom;
    g->live++;
    return t;
}

/* Switches from the running fiber to `to`. Returns when the caller's fiber
 * is resumed, after draining the pending-free list. */
static void switch_to(UnGuest* g, UnTask* from, UnTask* to) {
    g->current = to;
    *g->limit_slot = to->limit;
    un_fiber_switch(from->fiber, to->fiber);
    drain_pending(g);
}

static void task_entry(void* arg) {
    UnTask* t = arg;
    UnGuest* g = t->guest;
    drain_pending(g);
    g->ret_from_fork(g->ctx, t->fork_prev, t->id);
    un_guest_end(g, UN_GUEST_FATAL, "task returned from ret_from_fork");
}

static void boot_entry(void* arg) {
    UnTask* t = arg;
    UnGuest* g = t->guest;
    g->boot(g->boot_ctx);
    un_guest_end(g, UN_OK, NULL);
}

/* ---- ending -------------------------------------------------------- */

void un_guest_end(UnGuest* g, int reason, const char* message) {
    if (!g->ending) {
        g->ending = 1;
        g->reason = reason;
        g->message = message;
    } else if (g->message == NULL && message != NULL) {
        g->message = message;
    }
    UnTask* cur = g->current;
    if (cur == NULL) abort(); /* only guest code on a fiber can end the guest */
    /* The ending fiber is never resumed; the root frees it. */
    cur->next_dead = g->pending;
    g->pending = cur;
    g->current = NULL;
    *g->limit_slot = 0;
    un_fiber_switch(cur->fiber, g->root);
    abort(); /* unreachable: the root never resumes an ended fiber */
}

static void end_hook(void* ctx, int reason) __attribute__((noreturn));
static void end_hook(void* ctx, int reason) {
    un_guest_end(ctx, reason, NULL);
}

void un_guest_request_end(UnGuest* g, int reason) {
    if (!g->ending) {
        g->ending = 1;
        g->reason = reason;
    }
}

/* ---- the imports --------------------------------------------------- */

uint64_t un_wasm_switch_to(UnGuest* g, uint64_t prev, uint64_t next, uint32_t is_new, uint32_t prev_dead) {
    if (g->ending) un_guest_end(g, g->reason, NULL);
    UnTask* cur = g->current;

    /* Resolve the target before parking prev, so that a failure here ends
     * the guest with the running fiber owned only by un_guest_end. The JS
     * host parks first; the observable difference is only for next == prev,
     * handled below as the JS host behaves. */
    UnTask* target;
    if (is_new) {
        /* JS: dropStack(next) after parking prev; with next == prev that
         * drops prev's own stack, so prev is dead. */
        if (next == prev) prev_dead = 1;
        UnTask* stale = map_take(g, next);
        if (stale != NULL) task_free(g, stale);
        target = task_new(g, task_entry);
        if (target == NULL) un_guest_end(g, UN_GUEST_FATAL, "out of memory creating a task stack");
        target->id = next;
        target->fork_prev = prev;
    } else if (next == prev && !prev_dead) {
        /* JS: parks prev, then resumes it at once with prev. */
        UnTask* stale = map_take(g, prev);
        if (stale != NULL) task_free(g, stale);
        return prev;
    } else {
        target = map_take(g, next);
        if (target == NULL) un_guest_end(g, UN_GUEST_FATAL, "switch to unknown task");
        target->resume_value = prev;
    }

    /* Park prev, or mark its stack dead. */
    if (prev_dead) {
        cur->next_dead = g->pending;
        g->pending = cur;
    } else {
        /* A stale entry for prev can never be resumed again (the JS host
         * overwrites its resolver): drop it. */
        UnTask* stale = map_take(g, prev);
        if (stale != NULL) task_free(g, stale);
        cur->id = prev;
        if (map_put(g, cur) != 0) {
            target->next_dead = g->pending;
            g->pending = target;
            un_guest_end(g, UN_GUEST_FATAL, "out of memory parking a task");
        }
    }

    switch_to(g, cur, target);
    /* Resumed: a dead fiber never gets here. */
    return cur->resume_value;
}

void un_wasm_stack_drop(UnGuest* g, uint64_t task) {
    UnTask* t = map_take(g, task);
    if (t != NULL) task_free(g, t);
}

/* ---- running ------------------------------------------------------- */

UnGuest* un_guest_new(size_t stack_size, size_t headroom, uintptr_t* stack_limit_slot,
                      un_ret_from_fork_fn ret_from_fork, void* ctx) {
    UnGuest* g = calloc(1, sizeof *g);
    if (g == NULL) return NULL;
    g->stack_size = stack_size;
    g->headroom = headroom;
    g->limit_slot = stack_limit_slot;
    g->ret_from_fork = ret_from_fork;
    g->ctx = ctx;
    return g;
}

int un_guest_run(UnGuest* g, un_boot_fn boot, void* boot_ctx) {
    g->ending = 0;
    g->reason = UN_OK;
    g->message = NULL;
    g->boot = boot;
    g->boot_ctx = boot_ctx;
    g->root = un_fiber_for_thread();
    UnTask* first = g->root ? task_new(g, boot_entry) : NULL;
    if (first == NULL) {
        un_fiber_free(g->root);
        g->root = NULL;
        return UN_GUEST_FATAL;
    }

    void* saved = un_host_enter_fibers(end_hook, g);
    g->current = first;
    *g->limit_slot = first->limit;
    un_fiber_switch(g->root, first->fiber);
    /* The guest has ended: release every fiber. */
    un_host_leave_fibers(saved);
    *g->limit_slot = 0;
    drain_pending(g);
    for (size_t i = 0; i < g->cap; i++) {
        UnTask* t = g->slots[i];
        if (t != NULL && t != TOMBSTONE) task_free(g, t);
    }
    free(g->slots);
    g->slots = NULL;
    g->cap = g->count = g->used = 0;
    un_fiber_free(g->root);
    g->root = NULL;
    g->current = NULL;
    return g->reason;
}

void un_guest_free(UnGuest* g) {
    free(g);
}

const char* un_guest_message(const UnGuest* g) {
    return g->message;
}

size_t un_guest_live_fibers(const UnGuest* g) {
    return g->live;
}

size_t un_guest_parked_tasks(const UnGuest* g) {
    return g->count;
}

size_t un_guest_map_capacity(const UnGuest* g) {
    return g->cap;
}

size_t un_guest_map_used(const UnGuest* g) {
    return g->used;
}

size_t un_guest_task_backtrace(UnGuest* g, uint64_t id, uintptr_t* out, size_t max, int* complete) {
    UnTask** s = map_find(g, id);
    *complete = 0;
    return s == NULL ? 0 : un_fiber_backtrace((*s)->fiber, out, max, complete);
}
