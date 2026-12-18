/* Test helpers for the fiber switch (task 3.1): prove that un_fiber_swap
 * preserves every callee-saved register across a round trip through a
 * fiber that overwrites all of them. Not part of the guest-facing host.
 *
 * int un_fiber_test_check(void** save_sp, void* fiber_sp)
 *   Loads a known pattern into x19-x28 and d8-d15, switches to the fiber,
 *   and when the fiber switches back, returns 0 if every register still
 *   holds the pattern, else the number of the first register that differs
 *   (19-28 for x, 108-115 for d8-d15). Preserves the caller's registers.
 *
 * void un_fiber_test_clobber_swap(void** save_sp, void* new_sp)
 *   Overwrites x19-x28 and d8-d15 with garbage, then switches. Restores its
 *   own caller's registers when it is resumed. */

#if defined(__APPLE__)
#define SEP %%
#define SYM(name) _##name
#define FUNC(name) .globl SYM(name) %% .p2align 2 %% SYM(name):
#define END(name)
#else
#define SEP ;
#define SYM(name) name
#define FUNC(name) .globl name ; .type name, %function ; .p2align 2 ; name:
#define END(name) .size name, . - name
#endif

#define SAVE_ALL                    \
    sub     sp, sp, #160 SEP           \
    stp     d8, d9, [sp, #0] SEP       \
    stp     d10, d11, [sp, #16] SEP    \
    stp     d12, d13, [sp, #32] SEP    \
    stp     d14, d15, [sp, #48] SEP    \
    stp     x19, x20, [sp, #64] SEP    \
    stp     x21, x22, [sp, #80] SEP    \
    stp     x23, x24, [sp, #96] SEP    \
    stp     x25, x26, [sp, #112] SEP   \
    stp     x27, x28, [sp, #128] SEP   \
    stp     x29, x30, [sp, #144]

#define RESTORE_ALL                 \
    ldp     d8, d9, [sp, #0] SEP       \
    ldp     d10, d11, [sp, #16] SEP    \
    ldp     d12, d13, [sp, #32] SEP    \
    ldp     d14, d15, [sp, #48] SEP    \
    ldp     x19, x20, [sp, #64] SEP    \
    ldp     x21, x22, [sp, #80] SEP    \
    ldp     x23, x24, [sp, #96] SEP    \
    ldp     x25, x26, [sp, #112] SEP   \
    ldp     x27, x28, [sp, #128] SEP   \
    ldp     x29, x30, [sp, #144] SEP   \
    add     sp, sp, #160

#define CHECK_X(n)                  \
    cmp     x##n, (0x500 + n) SEP     \
    mov     x0, n SEP                 \
    b.ne    1f

#define CHECK_D(n)                  \
    fmov    x9, d##n SEP               \
    cmp     x9, (0x600 + n) SEP       \
    mov     x0, (100 + n) SEP         \
    b.ne    1f

    .text

FUNC(un_fiber_test_check)
    SAVE_ALL
    mov     x19, #0x513
    mov     x20, #0x514
    mov     x21, #0x515
    mov     x22, #0x516
    mov     x23, #0x517
    mov     x24, #0x518
    mov     x25, #0x519
    mov     x26, #0x51a
    mov     x27, #0x51b
    mov     x28, #0x51c
    mov     x9, #0x608
    fmov    d8, x9
    mov     x9, #0x609
    fmov    d9, x9
    mov     x9, #0x60a
    fmov    d10, x9
    mov     x9, #0x60b
    fmov    d11, x9
    mov     x9, #0x60c
    fmov    d12, x9
    mov     x9, #0x60d
    fmov    d13, x9
    mov     x9, #0x60e
    fmov    d14, x9
    mov     x9, #0x60f
    fmov    d15, x9
    bl      SYM(un_fiber_swap)
    CHECK_X(19)
    CHECK_X(20)
    CHECK_X(21)
    CHECK_X(22)
    CHECK_X(23)
    CHECK_X(24)
    CHECK_X(25)
    CHECK_X(26)
    CHECK_X(27)
    CHECK_X(28)
    CHECK_D(8)
    CHECK_D(9)
    CHECK_D(10)
    CHECK_D(11)
    CHECK_D(12)
    CHECK_D(13)
    CHECK_D(14)
    CHECK_D(15)
    mov     x0, #0
1:
    RESTORE_ALL
    ret
END(un_fiber_test_check)

FUNC(un_fiber_test_clobber_swap)
    SAVE_ALL
    mov     x9, #0xdead
    mov     x19, x9
    mov     x20, x9
    mov     x21, x9
    mov     x22, x9
    mov     x23, x9
    mov     x24, x9
    mov     x25, x9
    mov     x26, x9
    mov     x27, x9
    mov     x28, x9
    fmov    d8, x9
    fmov    d9, x9
    fmov    d10, x9
    fmov    d11, x9
    fmov    d12, x9
    fmov    d13, x9
    fmov    d14, x9
    fmov    d15, x9
    bl      SYM(un_fiber_swap)
    RESTORE_ALL
    ret
END(un_fiber_test_clobber_swap)

#if !defined(__APPLE__)
    .section .note.GNU-stack, "", %progbits
#endif
