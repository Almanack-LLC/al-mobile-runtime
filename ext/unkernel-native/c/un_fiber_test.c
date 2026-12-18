/* Test harness for the fiber layer (task 3.1), driven by tests/fiber.rs.
 * Not part of the guest-facing host. */
#include <errno.h>
#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <unistd.h>

#if defined(__APPLE__)
#include <mach/mach.h>
#endif

#include "un_fiber.h"
#include "un_host.h"

/* un_fiber_test_aarch64.S */
int un_fiber_test_check(void** save_sp, void* fiber_sp);
void un_fiber_test_clobber_swap(void** save_sp, void* new_sp);

/* The resident set size of this process, in bytes. */
uint64_t un_test_rss(void) {
#if defined(__APPLE__)
    mach_task_basic_info_data_t info;
    mach_msg_type_number_t count = MACH_TASK_BASIC_INFO_COUNT;
    if (task_info(mach_task_self(), MACH_TASK_BASIC_INFO, (task_info_t)&info, &count) != KERN_SUCCESS) return 0;
    return info.resident_size;
#else
    long pages = 0, resident = 0;
    FILE* f = fopen("/proc/self/statm", "r");
    if (f == NULL) return 0;
    if (fscanf(f, "%ld %ld", &pages, &resident) != 2) resident = 0;
    fclose(f);
    return (uint64_t)resident * (uint64_t)sysconf(_SC_PAGESIZE);
#endif
}

/* ---- create and switch -------------------------------------------- */

typedef struct {
    UnFiber* root;
    UnFiber* self;
    uint64_t counter;
    uintptr_t local_addr;
} PingPong;

static void ping_entry(void* arg) {
    PingPong* p = arg;
    volatile int local = 0;
    p->local_addr = (uintptr_t)&local;
    for (;;) {
        p->counter++;
        un_fiber_switch(p->self, p->root);
    }
}

/* Creates a fiber, switches to it `rounds` times (each switch increments a
 * counter on the fiber and comes back), and checks that the fiber ran on
 * its own stack. Returns the counter, or -1 / -2 on failure. */
int64_t un_fiber_test_pingpong(uint64_t rounds, size_t stack_size) {
    PingPong p = {0};
    p.root = un_fiber_for_thread();
    p.self = un_fiber_new(stack_size, ping_entry, &p);
    if (p.root == NULL || p.self == NULL) return -1;
    for (uint64_t i = 0; i < rounds; i++) un_fiber_switch(p.root, p.self);
    uintptr_t lo = un_fiber_stack_lo(p.self), hi = lo + un_fiber_stack_size(p.self);
    int on_own_stack = p.local_addr >= lo && p.local_addr < hi;
    un_fiber_free(p.self);
    un_fiber_free(p.root);
    return on_own_stack ? (int64_t)p.counter : -2;
}

/* ---- create, run and free many fibers ------------------------------ */

typedef struct {
    UnFiber* root;
    UnFiber* self;
    int ran;
} OneShot;

static void oneshot_entry(void* arg) {
    OneShot* o = arg;
    o->ran = 1;
    un_fiber_switch(o->self, o->root); /* never resumed */
    abort();
}

/* Creates, runs to its end and frees `count` fibers one after another.
 * Returns how many ran. */
uint64_t un_fiber_test_churn(uint64_t count, size_t stack_size) {
    UnFiber* root = un_fiber_for_thread();
    uint64_t ran = 0;
    for (uint64_t i = 0; i < count; i++) {
        OneShot o = {root, NULL, 0};
        o.self = un_fiber_new(stack_size, oneshot_entry, &o);
        if (o.self == NULL) break;
        un_fiber_switch(root, o.self);
        ran += (uint64_t)o.ran;
        un_fiber_free(o.self);
    }
    un_fiber_free(root);
    return ran;
}

/* ---- callee-saved registers ---------------------------------------- */

typedef struct {
    UnFiber* root;
    UnFiber* self;
} Clobber;

static void clobber_entry(void* arg) {
    Clobber* c = arg;
    for (;;) un_fiber_test_clobber_swap(un_fiber_sp_slot(c->self), *un_fiber_sp_slot(c->root));
}

/* Round trips through a fiber that overwrites every callee-saved register.
 * Returns 0 if the root's registers survived, else the register number
 * (see un_fiber_test_aarch64.S), or -1. */
int un_fiber_test_registers(int rounds) {
    Clobber c;
    c.root = un_fiber_for_thread();
    c.self = un_fiber_new(64 * 1024, clobber_entry, &c);
    if (c.root == NULL || c.self == NULL) return -1;
    int bad = 0;
    for (int i = 0; i < rounds && bad == 0; i++)
        bad = un_fiber_test_check(un_fiber_sp_slot(c.root), *un_fiber_sp_slot(c.self));
    un_fiber_free(c.self);
    un_fiber_free(c.root);
    return bad;
}

/* ---- a dead fiber freed from another stack ------------------------- */

typedef struct {
    UnFiber* root;
    UnFiber* a;
    UnFiber* b;
    uintptr_t a_stack_lo;
    int a_unmapped;
    int b_done;
} Dead;

static void dead_a_entry(void* arg) {
    Dead* d = arg;
    /* A's task is over: it switches to B for good, as a dead task does. */
    un_fiber_switch(d->a, d->b);
    abort();
}

static void dead_b_entry(void* arg) {
    Dead* d = arg;
    /* Running on B's stack, free A's stack. */
    un_fiber_free(d->a);
    d->a = NULL;
    /* msync on an unmapped range fails with ENOMEM. */
    d->a_unmapped = msync((void*)d->a_stack_lo, un_platform_page_size(), MS_ASYNC) == -1 && errno == ENOMEM;
    d->b_done = 1;
    un_fiber_switch(d->b, d->root);
    abort();
}

/* Returns 1 if A's stack was unmapped while B ran, and B got back to the
 * root; 0 otherwise; -1 on setup failure. */
int un_fiber_test_free_dead(void) {
    Dead d = {0};
    d.root = un_fiber_for_thread();
    d.a = un_fiber_new(64 * 1024, dead_a_entry, &d);
    d.b = un_fiber_new(64 * 1024, dead_b_entry, &d);
    if (d.root == NULL || d.a == NULL || d.b == NULL) return -1;
    d.a_stack_lo = un_fiber_stack_lo(d.a);
    un_fiber_switch(d.root, d.a);
    int ok = d.a == NULL && d.a_unmapped && d.b_done;
    un_fiber_free(d.b);
    un_fiber_free(d.root);
    return ok;
}

/* ---- the guard page ----------------------------------------------- */

/* The protection of the page at `addr` as the kernel reports it (VM_PROT_*
 * / PROT_* bits, which agree for read, write and execute), or -1. */
static int page_protection(uintptr_t addr) {
#if defined(__APPLE__)
    /* vm_region_64, not mach_vm_region: <mach/mach_vm.h> is unavailable on iOS. */
    vm_address_t a = addr;
    vm_size_t size = 0;
    vm_region_basic_info_data_64_t info;
    mach_msg_type_number_t count = VM_REGION_BASIC_INFO_COUNT_64;
    mach_port_t object = MACH_PORT_NULL;
    if (vm_region_64(mach_task_self(), &a, &size, VM_REGION_BASIC_INFO_64, (vm_region_info_t)&info, &count, &object)
        != KERN_SUCCESS || a > addr)
        return -1;
    return info.protection;
#else
    FILE* f = fopen("/proc/self/maps", "r");
    if (f == NULL) return -1;
    unsigned long lo, hi;
    char perms[5];
    int prot = -1;
    while (fscanf(f, "%lx-%lx %4s%*[^\n]", &lo, &hi, perms) == 3) {
        if (addr >= lo && addr < hi) {
            prot = (perms[0] == 'r' ? PROT_READ : 0) | (perms[1] == 'w' ? PROT_WRITE : 0)
                 | (perms[2] == 'x' ? PROT_EXEC : 0);
            break;
        }
    }
    fclose(f);
    return prot;
#endif
}

/* The protections of a new fiber's guard page and of its lowest and highest
 * usable stack pages, packed as guard | lo << 8 | hi << 16. */
int un_fiber_test_protections(void) {
    UnFiber* f = un_fiber_new(64 * 1024, oneshot_entry, NULL);
    if (f == NULL) return -1;
    size_t page = un_platform_page_size();
    uintptr_t lo = un_fiber_stack_lo(f);
    int guard = page_protection(lo - page);
    int low = page_protection(lo);
    int high = page_protection(lo + un_fiber_stack_size(f) - page);
    un_fiber_free(f);
    if (guard < 0 || low < 0 || high < 0) return -1;
    return guard | low << 8 | high << 16;
}
