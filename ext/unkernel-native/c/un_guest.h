/* A guest run on fibers, and the task-switching imports (design D3, task
 * 3.2), as in the pinned JS host (core.mjs: wasm_switch_to,
 * wasm_stack_drop, dropStack).
 *
 * All guest code runs on fibers. The kernel thread's own stack is the root
 * context: it starts the boot fiber, and it is where the guest ends, by a
 * switch (not a longjmp across stacks). The root releases every fiber when
 * the guest ends. */
#ifndef UN_GUEST_H
#define UN_GUEST_H

#include <stddef.h>
#include <stdint.h>

typedef struct UnGuest UnGuest;

/* The kernel's ret_from_fork(prev, next) export. It does not return
 * unless the guest is broken. */
typedef void (*un_ret_from_fork_fn)(void* ctx, uint64_t prev, uint64_t next);

/* The first guest code, run on the boot fiber (the kernel's _start). If it
 * returns, the guest ends with UN_OK. */
typedef void (*un_boot_fn)(void* ctx);

/* `stack_limit_slot` is the kernel instance's stackLimit field (w2c2 patch
 * 0003): each switch writes the incoming fiber's limit there, `headroom`
 * bytes above its guard page. */
UnGuest* un_guest_new(size_t stack_size, size_t headroom, uintptr_t* stack_limit_slot,
                      un_ret_from_fork_fn ret_from_fork, void* ctx);
void un_guest_free(UnGuest* g);

/* Runs the guest from `boot` on the calling thread until it ends. Returns
 * the reason (un_host.h); every fiber is released before it returns. Can be
 * called again for a new boot. */
int un_guest_run(UnGuest* g, un_boot_fn boot, void* boot_ctx);

/* Why the last run ended with UN_GUEST_FATAL, or NULL. */
const char* un_guest_message(const UnGuest* g);

/* The imports, called from the kernel on the running fiber. */
uint64_t un_wasm_switch_to(UnGuest* g, uint64_t prev, uint64_t next, uint32_t is_new, uint32_t prev_dead);
void un_wasm_stack_drop(UnGuest* g, uint64_t task);

/* Ends the guest from the running fiber: switches to the root context.
 * `message` (may be NULL) is kept for un_guest_message. */
void un_guest_end(UnGuest* g, int reason, const char* message) __attribute__((noreturn));

/* Marks the guest as ending from outside guest code (a host request or an
 * exit seen elsewhere): the next switch goes to the root context, as the
 * JS host's `if (k.result) return stackDropped()` does. */
void un_guest_request_end(UnGuest* g, int reason);

/* For tests: fibers alive now (running, parked or waiting to be freed),
 * not counting the root; and parked tasks. */
size_t un_guest_live_fibers(const UnGuest* g);
size_t un_guest_parked_tasks(const UnGuest* g);
size_t un_guest_map_capacity(const UnGuest* g);
size_t un_guest_map_used(const UnGuest* g); /* live entries + tombstones */

/* For tests: the return addresses on parked task `id`'s fiber
 * (un_fiber_backtrace, with its `*complete`); 0 if it is not parked. */
size_t un_guest_task_backtrace(UnGuest* g, uint64_t id, uintptr_t* out, size_t max, int* complete);

#endif
