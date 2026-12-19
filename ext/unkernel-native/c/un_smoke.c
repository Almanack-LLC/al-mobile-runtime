/* G1 harness (tasks.md 2.2, 2.3): the smoke module and the real kernel,
 * instantiated and called through guarded calls. Rust tests drive it
 * (tests/g1.rs). Nothing here is part of the guest-facing host. */
#include <pthread.h>
#include <stddef.h>
#include <stdlib.h>
#include <string.h>

#include "smoke.h"
#include "un_host.h"
#include "unkernel.h"

/* ---- shared ---------------------------------------------------------- */

static wasmMemory* un_memory_new(U32 pages, U32 max_pages) {
    wasmMemory* m = calloc(1, sizeof *m);
    if (m == NULL) return NULL;
    m->data = un_platform_map((size_t)pages * WASM_PAGE_SIZE);
    if (m->data == NULL) {
        free(m);
        return NULL;
    }
    m->size = (U64)pages * WASM_PAGE_SIZE;
    m->pages = pages;
    m->maxPages = max_pages;
    m->shared = false;
    return m;
}

static void un_memory_free(wasmMemory* m) {
    if (m == NULL) return;
    un_platform_unmap(m->data, (size_t)m->size);
    free(m);
}

/* Imports other than functions: only env.memory, for both modules. */
static _Thread_local wasmMemory* un_resolving_memory;
static void* un_resolve(WasmName module, WasmName name) {
    if (module.length == 3 && memcmp(module.data, "env", 3) == 0 && name.length == 6
        && memcmp(name.data, "memory", 6) == 0) {
        return un_resolving_memory;
    }
    return NULL;
}

/* ---- smoke module ---------------------------------------------------- */

typedef struct UnSmoke {
    m5_smokeInstance instance;
    wasmMemory* memory;
} UnSmoke;

static int smoke_instantiate(void* arg) {
    UnSmoke* s = arg;
    un_resolving_memory = s->memory;
    m5_smokeInstantiate(&s->instance, un_resolve);
    un_resolving_memory = NULL;
    return UN_OK;
}

int un_smoke_new(UnSmoke** out) {
    UnSmoke* s = calloc(1, sizeof *s);
    if (s == NULL) return -1;
    s->memory = un_memory_new(1, 1);
    if (s->memory == NULL) {
        free(s);
        return -1;
    }
    *out = s;
    return un_call_guarded(smoke_instantiate, s);
}

void un_smoke_free(UnSmoke* s) {
    m5_smokeFreeInstance(&s->instance);
    un_memory_free(s->memory);
    free(s);
}

uint32_t un_smoke_peek32(UnSmoke* s, uint32_t addr) {
    uint32_t v;
    memcpy(&v, s->memory->data + addr, 4);
    return v;
}

void un_smoke_poke32(UnSmoke* s, uint32_t addr, uint32_t v) {
    memcpy(s->memory->data + addr, &v, 4);
}

typedef struct {
    UnSmoke* s;
    int op;
    uint32_t a, b;
    uint64_t result;
} SmokeCall;

enum { OP_CALL, OP_LOAD, OP_STORE, OP_PAIRSUM, OP_BOOM, OP_RECURSE };

static int smoke_dispatch(void* arg) {
    SmokeCall* c = arg;
    m5_smokeInstance* i = &c->s->instance;
    switch (c->op) {
    case OP_CALL: c->result = m5_smokeExport4_call(i, c->a, c->b); break;
    case OP_LOAD: c->result = m5_smokeExport4_load(i, c->a); break;
    case OP_STORE: m5_smokeExport5_store(i, c->a, c->b); break;
    case OP_PAIRSUM: c->result = m5_smokeExport7_pairsum(i); break;
    case OP_BOOM: m5_smokeExport4_boom(i); break;
    case OP_RECURSE: c->result = m5_smokeExport7_recurse(i, c->a); break;
    }
    return UN_OK;
}

int un_smoke_op(UnSmoke* s, int op, uint32_t a, uint32_t b, uint64_t* result) {
    SmokeCall c = {s, op, a, b, 0};
    int r = un_call_guarded(smoke_dispatch, &c);
    *result = c.result;
    return r;
}

/* Runs `recurse` on a fresh thread whose stack is a mapped region with a
 * guard page at its low end. The stack limit is set `headroom` bytes above
 * the guard page, so the check must fire before the guard page is touched
 * (a guard-page hit would kill the test process). */
typedef struct {
    UnSmoke* s;
    int reason;
} RecurseRun;

static void* recurse_thread(void* arg) {
    RecurseRun* run = arg;
    uint64_t ignored;
    run->reason = un_smoke_op(run->s, OP_RECURSE, 1, 0, &ignored);
    return NULL;
}

int un_smoke_recurse_bounded(UnSmoke* s, size_t stack_size, size_t headroom, uint32_t* depth) {
    size_t page = un_platform_page_size();
    size_t total = stack_size + page;
    uint8_t* region = un_platform_map(total);
    if (region == NULL) return -1;
    if (un_platform_guard(region, page) != 0) {
        un_platform_unmap(region, total);
        return -1;
    }
    uint8_t* lo = region + page;

    pthread_attr_t attr;
    pthread_attr_init(&attr);
    pthread_attr_setstack(&attr, lo, stack_size);
    RecurseRun run = {s, -1};
    s->instance.common.stackLimit = (uintptr_t)(lo + headroom);
    pthread_t t;
    int rc = pthread_create(&t, &attr, recurse_thread, &run);
    if (rc == 0) pthread_join(t, NULL);
    pthread_attr_destroy(&attr);
    s->instance.common.stackLimit = 0;
    un_platform_unmap(region, total);
    *depth = un_smoke_peek32(s, 0);
    return rc == 0 ? run.reason : -1;
}

/* ---- the kernel ------------------------------------------------------ */

typedef struct UnKernel {
    m8_unkernelInstance instance;
    wasmMemory* memory;
} UnKernel;

static int kernel_instantiate(void* arg) {
    UnKernel* k = arg;
    un_resolving_memory = k->memory;
    m8_unkernelInstantiate(&k->instance, un_resolve);
    un_resolving_memory = NULL;
    return UN_OK;
}

int un_kernel_new(uint32_t pages, UnKernel** out) {
    UnKernel* k = calloc(1, sizeof *k);
    if (k == NULL) return -1;
    k->memory = un_memory_new(pages, 65536);
    if (k->memory == NULL) {
        free(k);
        return -1;
    }
    *out = k;
    return un_call_guarded(kernel_instantiate, k);
}

void un_kernel_free(UnKernel* k) {
    m8_unkernelFreeInstance(&k->instance);
    un_memory_free(k->memory);
    free(k);
}

uint32_t un_kernel_abi_version(UnKernel* k) {
    return m8_unkernelExport14_kwX5FabiX5Fversion(&k->instance);
}

uint32_t un_kernel_table_size(UnKernel* k) {
    return m8_unkernelExport25_X5FX5FindirectX5FfunctionX5Ftable(&k->instance)->size;
}

/* Copies the NUL-terminated string at the kernel's linux_banner symbol. */
size_t un_kernel_banner(UnKernel* k, char* buf, size_t n) {
    uint64_t addr = *m8_unkernelExport12_linuxX5Fbanner(&k->instance);
    if (n == 0 || addr >= k->memory->size) return 0;
    size_t i = 0;
    while (i + 1 < n && addr + i < k->memory->size && k->memory->data[addr + i] != 0) {
        buf[i] = (char)k->memory->data[addr + i];
        i++;
    }
    buf[i] = 0;
    return i;
}

uint8_t* un_kernel_memory(UnKernel* k, uint64_t* size) {
    *size = k->memory->size;
    return k->memory->data;
}

static int kernel_start(void* arg) {
    UnKernel* k = arg;
    m8_unkernelExport6_X5Fstart(&k->instance);
    return UN_OK;
}

/* Enters the kernel at _start. In G1 every import is a stub that ends the
 * run, so this returns UN_UNEXPECTED_IMPORT naming the first import the
 * kernel calls. */
int un_kernel_run_start(UnKernel* k) {
    return un_call_guarded(kernel_start, k);
}

/* For the fiber tests (c/un_guest_test.c): the smoke instance's stack-limit
 * field, and `recurse` called with no guarded root, so that a trap ends the
 * guest running on fibers. */
uintptr_t* un_smoke_limit_slot(UnSmoke* s) {
    return &s->instance.common.stackLimit;
}

uint32_t un_smoke_recurse_unguarded(UnSmoke* s, uint32_t x) {
    return m5_smokeExport7_recurse(&s->instance, x);
}

/* For the trap tests on fibers (task 3.4): a smoke call with no guarded
 * root, and the kernel's stack-limit field and _start without one. */
uint64_t un_smoke_op_unguarded(UnSmoke* s, int op, uint32_t a, uint32_t b) {
    SmokeCall c = {s, op, a, b, 0};
    smoke_dispatch(&c);
    return c.result;
}

uintptr_t* un_kernel_limit_slot(UnKernel* k) {
    return &k->instance.common.stackLimit;
}

void un_kernel_start_unguarded(UnKernel* k) {
    m8_unkernelExport6_X5Fstart(&k->instance);
}
