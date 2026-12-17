/* The C side of the native host (design D2, D4). Everything that ends a
 * guest or transfers control lives here, in C; Rust only returns status
 * codes to it. */
#ifndef UN_HOST_H
#define UN_HOST_H

#include <stddef.h>
#include <stdint.h>

#include "w2c2_base.h"

/* Reasons a guest run ends. Trap reasons mirror w2c2's Trap enum + 1;
 * host reasons follow. 0 means the guarded call returned normally. */
enum {
    UN_OK = 0,
    UN_TRAP_BASE = 1,                    /* + w2c2 Trap value */
    UN_STACK_EXHAUSTED = 100,
    UN_UNEXPECTED_IMPORT = 101,
};

/* A module instance with the stack-limit word in front of it (un_hooks.h).
 * `instance` must be the first member of the generated instance struct,
 * which w2c2 guarantees (`wasmModuleInstance common`). */
#define UN_BOX(T)                                                            \
    struct {                                                                 \
        uintptr_t stack_limit;                                               \
        T instance;                                                          \
    }

/* The root context of the current guest run: a guarded call returns here
 * on a trap. G1 uses one stack; group 3 makes this the root fiber. */
typedef int (*un_guarded_fn)(void* arg);
int un_call_guarded(un_guarded_fn fn, void* arg);

/* The name of the import that ended the last run with
 * UN_UNEXPECTED_IMPORT, or NULL. */
const char* un_last_unexpected_import(void);

void un_unexpected_import(wasmModuleInstance* instance, const char* name)
    __attribute__((noreturn));

/* Platform memory (un_platform.c): the only mapping function in the host
 * (design D10). It never maps memory executable. */
void* un_platform_map(size_t size);
int un_platform_guard(void* addr, size_t size);
void un_platform_unmap(void* addr, size_t size);
size_t un_platform_page_size(void);

#endif
