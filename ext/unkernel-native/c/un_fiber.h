/* Fibers (design D3, task 3.1): guard-paged stacks and an aarch64 context
 * switch. Only the C layer switches stacks (design D2). A fiber's stack is
 * mapped with un_platform_map, with a PROT_NONE guard page below it. */
#ifndef UN_FIBER_H
#define UN_FIBER_H

#include <stddef.h>
#include <stdint.h>

typedef struct UnFiber UnFiber;

/* A fiber for the calling thread's own stack: a place to save its context
 * when it switches away. It maps nothing. */
UnFiber* un_fiber_for_thread(void);

/* A new fiber with a stack of `stack_size` bytes (rounded up to pages),
 * which starts in entry(arg) the first time it is switched to. entry must
 * never return: a fiber ends by switching away for good, and another fiber
 * frees it. Returns NULL if memory is short. */
UnFiber* un_fiber_new(size_t stack_size, void (*entry)(void* arg), void* arg);

/* Saves the running context into `from` and resumes `to`. Returns when
 * some fiber switches back to `from`. `from` must be the running fiber. */
void un_fiber_switch(UnFiber* from, UnFiber* to);

/* Releases a fiber and unmaps its stack. Never the running fiber: a dead
 * fiber's stack is freed from another stack (design D3). */
void un_fiber_free(UnFiber* f);

/* The lowest usable address of the fiber's stack (just above the guard
 * page) and its usable size; 0 for a thread fiber. */
uintptr_t un_fiber_stack_lo(const UnFiber* f);
size_t un_fiber_stack_size(const UnFiber* f);

/* For the register tests in un_fiber_test_aarch64.S only: where the fiber's
 * stack pointer is saved while it is not running. */
void** un_fiber_sp_slot(UnFiber* f);

/* The return addresses on a parked fiber's stack, innermost first, by its
 * frame-pointer chain (both aarch64 ABIs keep frame pointers; the host C is
 * built with -fno-omit-frame-pointer). Returns how many were found, at most
 * `max`. `*complete` is 1 only if the walk reached the fiber's base (the
 * zero frame pointer un_fiber_new starts with) through records that all lie
 * inside the stack; 0 if it stopped early, ran out of room, or found a bad
 * record. 0 frames for a thread fiber. Used by tests to check that no Rust
 * frame sits on a parked fiber (design D2). */
size_t un_fiber_backtrace(const UnFiber* f, uintptr_t* out, size_t max, int* complete);

#endif
