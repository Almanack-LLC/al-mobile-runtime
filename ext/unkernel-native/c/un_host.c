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

static void un_end(int reason) __attribute__((noreturn));
static void un_end(int reason) {
    if (un_root == NULL) {
        /* A trap outside any guarded call is a host bug. */
        abort();
    }
    longjmp(*un_root, reason);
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
