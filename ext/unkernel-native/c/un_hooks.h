/* Force-included into every translation unit, generated or host (build.rs).
 *
 * Stack exhaustion (design D4): every generated function compares the
 * stack pointer with the stack limit of the code running on its instance,
 * and traps through the normal path while the stack is still healthy. The
 * limit is the `stackLimit` field this repo's w2c2 patch 0003 adds to
 * `wasmModuleInstance`; each fiber switch rewrites it (un_guest.c). Stacks
 * grow down on every target we build.
 *
 * The check reads the real stack pointer after the prologue, not the frame
 * address: a frame address can sit a whole frame above sp, so a caller
 * could pass with its own frame already below the limit, and the callee's
 * frame would come on top of that. With sp, a passing caller has sp >= the
 * limit, so the most a callee can use below the limit before its own check
 * is its own pre-check frame. The headroom between the limit and the guard
 * page must cover the largest such frame plus the trap path (task 2.3;
 * docs/milestones/n1.md). aarch64 only: N1 builds no other target. */
#ifndef UN_HOOKS_H
#define UN_HOOKS_H

#include <stdint.h>

#if !defined(__aarch64__)
#error "the N1 stack check reads sp with aarch64 assembly"
#endif

void un_stack_exhausted(void) __attribute__((noreturn, cold));

static inline __attribute__((always_inline)) uintptr_t un_sp(void) {
    uintptr_t sp;
    __asm__("mov %0, sp" : "=r"(sp));
    return sp;
}

#define W2C2_FUNCTION_ENTRY                                                    \
    const char un_entry_ __attribute__((unused)) =                             \
        (__builtin_expect(un_sp() < instance->stackLimit, 0)                   \
             ? (un_stack_exhausted(), (char)0)                                 \
             : (char)0);

#endif
