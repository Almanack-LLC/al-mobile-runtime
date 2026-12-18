/* Fibers (design D3, task 3.1). The register switch is un_fiber_swap in
 * un_fiber_aarch64.S. */
#include "un_fiber.h"

#include <stdlib.h>

#include "un_host.h"

#if !defined(__aarch64__)
#error "the N1 fiber layer supports aarch64 only (iOS, Android arm64, macOS arm64)"
#endif

/* un_fiber_aarch64.S */
void un_fiber_swap(void** save_sp, void* new_sp);
void un_fiber_boot(void);

/* The frame un_fiber_swap pushes and pops, lowest address first. */
enum { UN_SWAP_FRAME = 160 };
typedef struct {
    uint64_t d8_15[8];
    uint64_t x19_28[10];
    uint64_t x29, x30;
} UnSwapFrame;
_Static_assert(sizeof(UnSwapFrame) == UN_SWAP_FRAME, "matches un_fiber_aarch64.S");

struct UnFiber {
    void* sp;        /* saved stack pointer while not running */
    uint8_t* map;    /* guard page + stack, or NULL for a thread fiber */
    size_t map_size;
    size_t guard;
};

static size_t round_up(size_t n, size_t to) {
    return (n + to - 1) / to * to;
}

UnFiber* un_fiber_for_thread(void) {
    return calloc(1, sizeof(UnFiber));
}

UnFiber* un_fiber_new(size_t stack_size, void (*entry)(void* arg), void* arg) {
    size_t page = un_platform_page_size();
    size_t stack = round_up(stack_size < 4 * page ? 4 * page : stack_size, page);
    UnFiber* f = calloc(1, sizeof *f);
    if (f == NULL) return NULL;
    f->guard = page;
    f->map_size = page + stack;
    f->map = un_platform_map(f->map_size);
    if (f->map == NULL) {
        free(f);
        return NULL;
    }
    if (un_platform_guard(f->map, page) != 0) {
        un_platform_unmap(f->map, f->map_size);
        free(f);
        return NULL;
    }
    /* The first switch to the fiber pops this frame and returns into
     * un_fiber_boot, which calls x19(x20). x29 = 0 ends frame-pointer
     * backtraces at the fiber's base. */
    uint8_t* top = f->map + f->map_size; /* page-aligned, so 16-aligned */
    UnSwapFrame* frame = (UnSwapFrame*)(top - UN_SWAP_FRAME);
    frame->x19_28[0] = (uint64_t)(uintptr_t)entry;
    frame->x19_28[1] = (uint64_t)(uintptr_t)arg;
    frame->x29 = 0;
    frame->x30 = (uint64_t)(uintptr_t)un_fiber_boot;
    f->sp = frame;
    return f;
}

void un_fiber_switch(UnFiber* from, UnFiber* to) {
    un_fiber_swap(&from->sp, to->sp);
}

void un_fiber_free(UnFiber* f) {
    if (f == NULL) return;
    if (f->map != NULL) un_platform_unmap(f->map, f->map_size);
    free(f);
}

uintptr_t un_fiber_stack_lo(const UnFiber* f) {
    return f->map == NULL ? 0 : (uintptr_t)(f->map + f->guard);
}

size_t un_fiber_stack_size(const UnFiber* f) {
    return f->map == NULL ? 0 : f->map_size - f->guard;
}

void** un_fiber_sp_slot(UnFiber* f) {
    return &f->sp;
}

size_t un_fiber_backtrace(const UnFiber* f, uintptr_t* out, size_t max) {
    if (f->map == NULL || f->sp == NULL || max == 0) return 0;
    uintptr_t lo = un_fiber_stack_lo(f), hi = lo + un_fiber_stack_size(f);
    const UnSwapFrame* frame = f->sp;
    size_t n = 0;
    out[n++] = (uintptr_t)frame->x30; /* back into un_fiber_switch's caller */
    uintptr_t fp = (uintptr_t)frame->x29;
    while (n < max && fp >= lo && fp + 16 <= hi && (fp & 15) == 0) {
        const uintptr_t* rec = (const uintptr_t*)fp; /* {caller fp, return address} */
        if (rec[1] == 0) break;
        out[n++] = rec[1];
        if (rec[0] <= fp) break; /* callers sit higher; 0 ends the chain */
        fp = rec[0];
    }
    return n;
}

/* Called by un_fiber_boot if a fiber's entry function returns. */
void un_fiber_returned(void) __attribute__((noreturn));
void un_fiber_returned(void) {
    abort();
}
