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
    UN_GUEST_FATAL = 102,               /* host-detected guest failure; see un_guest_message */
};

/* The root context of the current guest run: a guarded call returns here
 * on a trap. G1 uses one stack; group 3 makes this the root fiber. */
typedef int (*un_guarded_fn)(void* arg);
int un_call_guarded(un_guarded_fn fn, void* arg);

/* Guests on fibers (un_guest.c). un_host_enter_fibers clears the guarded
 * root for the guest's duration and returns the saved one; a trap with no
 * guarded call on the running stack then calls `hook`, which must not
 * return. un_host_leave_fibers restores the saved root. */
typedef void (*un_end_hook_fn)(void* ctx, int reason) __attribute__((noreturn));
void* un_host_enter_fibers(un_end_hook_fn hook, void* ctx);
void un_host_leave_fibers(void* saved_root);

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
