/* Force-included into every translation unit, generated or host (build.rs).
 *
 * Stack exhaustion (design D4): every generated function compares its frame
 * address with the stack limit of the code running on its instance, and
 * traps through the normal path while the stack is still healthy. The limit
 * is the `stackLimit` field this repo's w2c2 patch 0003 adds to
 * `wasmModuleInstance`; a switch between fibers rewrites it (group 3).
 * Stacks grow down on every target we build (aarch64, x86_64).
 *
 * The check runs after the function's prologue has allocated its frame, and
 * `__builtin_frame_address(0)` can sit above the stack pointer, so the
 * headroom between the limit and the guard page must cover the largest
 * generated frame plus whatever runs after a failed check (trap reporting).
 * G1 measured it on the smoke module only; group 3 measures it for the
 * kernel (docs/milestones/n1.md). */
#ifndef UN_HOOKS_H
#define UN_HOOKS_H

#include <stdint.h>

void un_stack_exhausted(void) __attribute__((noreturn, cold));

#define W2C2_FUNCTION_ENTRY                                                    \
    const char un_entry_ __attribute__((unused)) =                             \
        (__builtin_expect((uintptr_t)__builtin_frame_address(0)                \
                              < instance->stackLimit,                          \
                          0)                                                   \
             ? (un_stack_exhausted(), (char)0)                                 \
             : (char)0);

#endif
