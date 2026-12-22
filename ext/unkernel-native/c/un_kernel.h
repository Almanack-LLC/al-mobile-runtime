/* The kernel runner (design D3, D8, D9): the translated unkernel.wasm
 * instance, its memory, and the hosts its imports reach (c/un_imports.c).
 *
 * Two ways to make one:
 *  - un_kernel_new: a *bare* kernel with no host attached. Every import
 *    ends the run with UN_UNEXPECTED_IMPORT naming itself, as the G1 import
 *    stubs did (tasks 2.1, 3.4).
 *  - un_kernel_create: a kernel with WASI, the idle wait, block devices,
 *    serial (0 ports), boot assets and fibers attached, booted with
 *    un_kernel_boot.
 *
 * Threads. un_kernel_boot runs on the calling thread, which becomes the
 * kernel thread. un_kernel_push_stdin, un_kernel_take_console,
 * un_kernel_set_console_size and un_kernel_request_end are thread-safe and
 * may be called while it runs. un_kernel_free may only run after
 * un_kernel_boot has returned AND every other thread has stopped calling
 * those functions. */
#ifndef UN_KERNEL_H
#define UN_KERNEL_H

#include <stddef.h>
#include <stdint.h>

#include "un_boot_assets.h"
#include "un_vsock.h"
#include "un_wait.h"
#include "un_wasi.h"

typedef struct UnKernel UnKernel;

/* The pinned kernel's env.memory: unshared wasm32, min 175 pages, max
 * 65,536 (4 GiB). The JS host allocates max = initial. */
enum {
    UN_KERNEL_MIN_PAGES = 175,
    UN_KERNEL_MAX_PAGES = 65536,
    UN_KERNEL_DEFAULT_MIB = 512,
};

/* IRQ masks, as the JS host's raw setIrqBits/raiseIrq values. */
enum {
    UN_IRQ_CONSOLE = 2,        /* sendInput, setConsoleSize (core.mjs:24227, 24234) */
    UN_IRQ_VSOCK = 1u << 6,    /* VsockDevice raise: raiseIrq(6) (core.mjs:23696) */
    UN_IRQ_SERIAL = 1u << 12,  /* SerialDevice raise: raiseIrq(12) */
};

typedef struct UnKernelConfig {
    uint32_t memory_mib;           /* 0: UN_KERNEL_DEFAULT_MIB */
    const char* distro_path;       /* erofs/ext4 image, read-only; NULL for none */
    const char* overlay_path;      /* overlay disk (writes kept in memory); NULL for none */
    const UnBootOverrides* boot;   /* NULL: bundled initrd and cmdline (has_disks is set
                                      from the paths above either way) */
    size_t stack_size;             /* per task fiber; 0: 1 MiB */
    size_t headroom;               /* above the guard page; 0: 64 KiB */
    uint32_t cols, rows;           /* console size; 0: 80x24 */
    int no_vsock;                  /* 0: vsock enabled; non-zero: disabled (-ENODEV) */
} UnKernelConfig;

/* How a boot ended. */
typedef enum {
    UN_END_HALT = 1,     /* proc_exit with a code other than 253 */
    UN_END_PANIC = 2,    /* proc_exit(253): a kernel panic; message is the stderr text */
    UN_END_TRAP = 3,     /* a wasm trap or stack exhaustion */
    UN_END_FATAL = 4,    /* a host-detected guest failure, an unexpected import, a host panic */
    UN_END_STOPPED = 5,  /* un_kernel_request_end */
} UnEndKind;

typedef struct UnKernelResult {
    int reason;          /* un_host.h reason */
    UnEndKind kind;
    uint32_t exit_code;  /* for UN_END_HALT and UN_END_PANIC */
    char message[1024];  /* NUL-terminated; may be empty */
} UnKernelResult;

/* A bare kernel with `pages` pages of memory. Returns the instantiation's
 * reason (UN_OK, or a trap reason); *out is set either way and must be
 * freed. */
int un_kernel_new(uint32_t pages, UnKernel** out);

/* A kernel ready to boot: memory, hosts and disks set up, the module
 * instantiated, the IRQ word and the initrd placement checked. Returns NULL
 * with a message in `err` (may be NULL) on failure.
 *
 * `cfg` and everything it points to (paths, boot overrides, a custom
 * initrd's bytes, the cmdline) are borrowed for this call only: the kernel
 * opens the disks and copies the initrd and cmdline, so the caller may free
 * them once it returns.
 *
 * As JS bootKernel (core.mjs:30283): a distro with no initrd (UN_INITRD_NONE,
 * or UN_INITRD_CUSTOM with NULL bytes) and no cmdline is refused, since the
 * generic disk cmdline cannot mount it. Custom bytes of length 0 count as an
 * initrd, as an empty Uint8Array does in JS. */
UnKernel* un_kernel_create(const UnKernelConfig* cfg, char* err, size_t err_len);

/* Runs the guest from _start until it ends. Only once per kernel; make a
 * new one to boot again. Returns result->reason. */
int un_kernel_boot(UnKernel* k, UnKernelResult* result);

/* Thread-safe host I/O. */
int un_kernel_push_stdin(UnKernel* k, const uint8_t* data, size_t len);
size_t un_kernel_console_pending(UnKernel* k);
size_t un_kernel_take_console(UnKernel* k, uint8_t* dst, size_t cap);
void un_kernel_set_output_cb(UnKernel* k, un_wasi_output_fn cb, void* ctx);
#ifdef UN_APP_TEST_HOOKS
int un_kernel_push_console_out(UnKernel* k, const uint8_t* data, size_t len);
#endif
void un_kernel_set_console_size(UnKernel* k, uint32_t cols, uint32_t rows);
/* Asks the guest to stop; it ends with UN_HOST_STOP at its next safe point
 * (poll_oneoff, sched_yield or wasm_switch_to). */
void un_kernel_request_end(UnKernel* k);

/* Idle-wait diagnostics (thread-safe; forwards to un_wait_*). */
void un_kernel_wait_current(UnKernel* k, UnWaitRecord* out);
int un_kernel_wait_watch(UnKernel* k, uint64_t id);
int un_kernel_wait_watched(UnKernel* k, uint64_t id, UnWaitRecord* out);

/* Raises IRQ bits from any thread: folded into the guest's wasm_host_irqs
 * word by the kernel thread at its next guest re-entry; dropped once the
 * guest has ended. */
void un_kernel_raise(UnKernel* k, uint32_t mask);

/* Returns the kernel's refcounted vsock transport (borrowed while k is alive;
 * callers may retain via un_vsock_retain / un_vsock_connect). */
UnVsock* un_kernel_vsock(UnKernel* k);

void un_kernel_free(UnKernel* k);

/* Introspection (tests, CLI). */
uint32_t un_kernel_abi_version(UnKernel* k);
uint32_t un_kernel_table_size(UnKernel* k);
size_t un_kernel_banner(UnKernel* k, char* buf, size_t n);
uint8_t* un_kernel_memory(UnKernel* k, uint64_t* size);
/* The guest's IRQ word (0 if the kernel has none), read on the kernel
 * thread or after boot. */
uint32_t un_kernel_irq_word(UnKernel* k);

/* G1 / 3.4 entry points on a bare kernel. */
int un_kernel_run_start(UnKernel* k);
uintptr_t* un_kernel_limit_slot(UnKernel* k);
void un_kernel_start_unguarded(UnKernel* k);

#endif
