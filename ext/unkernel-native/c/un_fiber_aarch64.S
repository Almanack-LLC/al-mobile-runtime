/* aarch64 context switch for the fiber layer (design D3, task 3.1).
 *
 * void un_fiber_swap(void** save_sp, void* new_sp)
 *   Pushes the AAPCS64 callee-saved registers (d8-d15, x19-x28, x29, x30)
 *   onto the current stack, stores sp in *save_sp, loads sp = new_sp, pops
 *   the same frame and returns into the resumed context. x18 (the platform
 *   register on Apple and Android) is not touched.
 *
 * un_fiber_boot
 *   Where a new fiber's first switch returns to: calls x19(x20), the entry
 *   function and its argument placed in the initial frame by un_fiber_new.
 *
 * The frame layout matches UnSwapFrame in un_fiber.c. */

#if defined(__APPLE__)
#define SYM(name) _##name
#define FUNC(name) .globl SYM(name) %% .p2align 2 %% SYM(name):
#define END(name)
#else
#define SYM(name) name
#define FUNC(name) .globl name ; .type name, %function ; .p2align 2 ; name:
#define END(name) .size name, . - name
#endif

    .text

FUNC(un_fiber_swap)
    hint    #34                     /* bti c: a no-op where BTI is off */
    sub     sp, sp, #160
    stp     d8, d9, [sp, #0]
    stp     d10, d11, [sp, #16]
    stp     d12, d13, [sp, #32]
    stp     d14, d15, [sp, #48]
    stp     x19, x20, [sp, #64]
    stp     x21, x22, [sp, #80]
    stp     x23, x24, [sp, #96]
    stp     x25, x26, [sp, #112]
    stp     x27, x28, [sp, #128]
    stp     x29, x30, [sp, #144]
    mov     x9, sp
    str     x9, [x0]
    mov     sp, x1
    ldp     d8, d9, [sp, #0]
    ldp     d10, d11, [sp, #16]
    ldp     d12, d13, [sp, #32]
    ldp     d14, d15, [sp, #48]
    ldp     x19, x20, [sp, #64]
    ldp     x21, x22, [sp, #80]
    ldp     x23, x24, [sp, #96]
    ldp     x25, x26, [sp, #112]
    ldp     x27, x28, [sp, #128]
    ldp     x29, x30, [sp, #144]
    add     sp, sp, #160
    ret
END(un_fiber_swap)

FUNC(un_fiber_boot)
    mov     x0, x20
    blr     x19
    bl      SYM(un_fiber_returned)
    brk     #0
END(un_fiber_boot)

#if !defined(__APPLE__)
    .section .note.GNU-stack, "", %progbits
#endif
