/* UnKernel's layout, shared by un_kernel.c and un_imports.c only. */
#ifndef UN_KERNEL_INTERNAL_H
#define UN_KERNEL_INTERNAL_H

#include <stdatomic.h>
#include <stdint.h>
#include <string.h>

#include "un_block.h"
#include "un_guest.h"
#include "un_kernel.h"
#include "un_serial.h"
#include "un_vsock.h"
#include "un_wait.h"
#include "un_wasi.h"
#include "unkernel.h"
#include "w2c2_base.h"

struct UnKernel {
    /* First member: an import's wasmModuleInstance* is this UnKernel. */
    m8_unkernelInstance instance;
    wasmMemory* memory;
    /* All NULL in a bare kernel (un_kernel_new). */
    UnWaitState* wait;
    UnWasi* wasi;
    UnBlock* block;
    UnSerial* serial;
    UnVsock* vsock;
    UnGuest* guest;
    int bare;
    int booted;
    /* Guest offset of the wasm_host_irqs word, or UINT64_MAX if the kernel
     * has none or it lies outside memory. */
    uint64_t irq_addr;
    /* IRQ bits raised by any thread, not yet in the guest word. */
    _Atomic uint32_t irq_pending;
    /* Set once the guest has ended: later raises are dropped (JS raiseIrq's
     * `if (!this.result)`). */
    _Atomic int ended;
    UnKernelConfig cfg;  /* its pointers are cleared: borrowed by create only */
    UnBootConfig boot;
    /* The kernel's own copy of a caller-supplied initrd (boot.initrd_data
     * then points here); NULL with the bundled one. */
    uint8_t* initrd_copy;
    /* The guest entries: the kernel's _start and ret_from_fork exports,
     * replaced only by the C tests (c/un_kernel_test.c). */
    void (*start)(UnKernel* k);
    void (*ret_from_fork)(UnKernel* k, uint64_t prev, uint64_t next);
};

static inline UnKernel* un_k(wasmModuleInstance* i) {
    return (UnKernel*)i;
}

/* Kernel thread only: moves pending IRQ bits into the guest's word. The
 * fast path is one relaxed load. Only the kernel thread writes guest
 * memory (design D5). */
static inline void un_kernel_fold_irqs(UnKernel* k) {
    if (atomic_load_explicit(&k->irq_pending, memory_order_relaxed) == 0) return;
    uint32_t bits = atomic_exchange_explicit(&k->irq_pending, 0, memory_order_acquire);
    if (bits == 0 || k->irq_addr == UINT64_MAX) return;
    uint8_t* p = k->memory->data + k->irq_addr;
    uint32_t v;
    memcpy(&v, p, 4); /* wasm memory is little-endian, as is aarch64 */
    v |= bits;
    memcpy(p, &v, 4);
}

#endif
