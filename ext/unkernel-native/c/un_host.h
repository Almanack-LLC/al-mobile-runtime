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
    UN_PROC_EXIT = 103,                 /* proc_exit; code from un_last_exit_code */
    UN_HOST_PANIC = 104,                /* a Rust import panicked (design D2) */
    UN_HOST_STOP = 105,                 /* the app asked the guest to stop (un_kernel_request_end) */
};

/* The Rust boundary (design D2). Every import is a C function; when it
 * needs Rust it calls an `extern "C"` Rust function named un_rs_*, which
 * runs its body under catch_unwind and returns an UnRsStatus. The C
 * function then passes the status to un_rs_finish, which returns the value
 * or, after Rust has returned, performs the terminal transfer. Rust never
 * traps, exits or switches stacks itself. */
enum {
    UN_RS_OK = 0,     /* value is the import's result */
    UN_RS_END = 1,    /* end the guest with `reason`; for UN_PROC_EXIT, value is the exit code */
    UN_RS_PANIC = 2,  /* the Rust body panicked: ends with UN_HOST_PANIC */
};
typedef struct UnRsStatus {
    int32_t code;
    int32_t reason;
    uint64_t value;
} UnRsStatus;
uint64_t un_rs_finish(UnRsStatus status);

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

/* Transfers to the root context (or fiber end hook) with `reason` (design D3, D4). */
void un_host_end(int reason) __attribute__((noreturn));

/* Records the exit code and transfers to the root context (design D3). */
void un_proc_exit_transfer(uint32_t code) __attribute__((noreturn));
uint32_t un_last_exit_code(void);

/* Platform memory (un_platform.c): the only mapping function in the host
 * (design D10). It never maps memory executable. */
void* un_platform_map(size_t size);
int un_platform_guard(void* addr, size_t size);
void un_platform_unmap(void* addr, size_t size);
size_t un_platform_page_size(void);

/* Linear memories (un_smoke.c), mapped with un_platform_map: never
 * executable, zero-filled lazily by the OS. */
wasmMemory* un_memory_new(U32 pages, U32 max_pages);
void un_memory_free(wasmMemory* m);
/* The import resolver for both modules: it only resolves env.memory, to
 * the memory set with un_set_resolving_memory on this thread. Functions
 * link statically. */
void un_set_resolving_memory(wasmMemory* m);
void* un_resolve(WasmName module, WasmName name);

#endif
