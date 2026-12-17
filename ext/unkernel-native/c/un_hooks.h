/* Force-included into every translation unit, generated or host (build.rs).
 *
 * Stack exhaustion (design D4): every generated function compares its frame
 * address with the stack limit of the fiber that runs it, and traps through
 * the normal path while the stack is still healthy. The limit is stored in
 * the word just before the module instance (UnBox in un_host.h), so the
 * check is one load and one compare, with no thread-local access. A switch
 * between fibers rewrites that word (group 3). Stacks grow down on every
 * target we build (aarch64, x86_64). */
#ifndef UN_HOOKS_H
#define UN_HOOKS_H

#include <stdint.h>

void un_stack_exhausted(void) __attribute__((noreturn, cold));

#define W2C2_FUNCTION_ENTRY                                                    \
    const char un_entry_ __attribute__((unused)) =                             \
        (__builtin_expect((uintptr_t)__builtin_frame_address(0)                \
                              < ((const uintptr_t*)(const void*)instance)[-1], \
                          0)                                                   \
             ? (un_stack_exhausted(), (char)0)                                 \
             : (char)0);

#endif
