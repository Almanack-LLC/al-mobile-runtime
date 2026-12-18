/* Traps and the root context (design D4). A trap never unwinds: it records
 * the reason and jumps back to the root context of the current run. Only
 * C frames (generated code and this layer) sit between the root and the
 * trap, by the boundary rule of design D2. */
#include "un_host.h"

#include <setjmp.h>
#include <stdlib.h>

/* One guest run at a time per kernel thread. */
static _Thread_local jmp_buf* un_root;
static _Thread_local const char* un_import_name;
static _Thread_local uint32_t un_exit_code;

int un_call_guarded(un_guarded_fn fn, void* arg) {
    jmp_buf here;
    jmp_buf* outer = un_root;
    int reason = setjmp(here);
    if (reason == 0) {
        un_root = &here;
        reason = fn(arg);
    }
    un_root = outer;
    return reason;
}

/* While a guest runs on fibers (un_guest.c), a trap with no guarded call
 * on the current stack ends the guest through this hook, which switches to
 * the root fiber instead of jumping across stacks. */
static _Thread_local un_end_hook_fn un_end_hook;
static _Thread_local void* un_end_hook_ctx;

void* un_host_enter_fibers(un_end_hook_fn hook, void* ctx) {
    jmp_buf* outer = un_root;
    un_root = NULL;
    un_end_hook = hook;
    un_end_hook_ctx = ctx;
    return outer;
}

void un_host_leave_fibers(void* saved_root) {
    un_end_hook = NULL;
    un_end_hook_ctx = NULL;
    un_root = saved_root;
}

static void un_end(int reason) __attribute__((noreturn));
static void un_end(int reason) {
    /* A guarded call on the current stack (always the innermost) first. */
    if (un_root != NULL) longjmp(*un_root, reason);
    if (un_end_hook != NULL) un_end_hook(un_end_hook_ctx, reason);
    /* A trap outside any guarded call or guest is a host bug. */
    abort();
}

/* Called by generated code (w2c2_base.h). */
void trap(Trap t) {
    un_end(UN_TRAP_BASE + (int)t);
}

void un_stack_exhausted(void) {
    un_end(UN_STACK_EXHAUSTED);
}

void un_unexpected_import(wasmModuleInstance* instance, const char* name) {
    (void)instance;
    un_import_name = name;
    un_end(UN_UNEXPECTED_IMPORT);
}

const char* un_last_unexpected_import(void) {
    return un_import_name;
}

void un_host_end(int reason) {
    un_end(reason);
}

void un_proc_exit_transfer(uint32_t code) {
    un_exit_code = code;
    un_end(UN_PROC_EXIT);
}

uint32_t un_last_exit_code(void) {
    return un_exit_code;
}

uint64_t un_rs_finish(UnRsStatus s) {
    switch (s.code) {
    case UN_RS_OK:
        return s.value;
    case UN_RS_END:
        if (s.reason == UN_PROC_EXIT) un_proc_exit_transfer((uint32_t)s.value);
        /* A Rust import may not claim a normal return as an ending. */
        un_end(s.reason == UN_OK ? UN_HOST_PANIC : s.reason);
    default:
        un_end(UN_HOST_PANIC);
    }
}
