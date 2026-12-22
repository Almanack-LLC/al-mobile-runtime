/* The kernel runner (design D3, D8, D9). See un_kernel.h. Boot order and
 * checks follow the pinned JS host's Kernel.boot (core.mjs ~24560-24680). */
#include "un_kernel.h"

#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>

#include "un_host.h"
#include "un_kernel_internal.h"

enum {
    DEFAULT_STACK = 1 << 20,
    DEFAULT_HEADROOM = 64 << 10,
    INITRD_GAP = 32 << 20, /* JS: start < kernelEnd + 33554432 fails */
};

static void errf(char* err, size_t n, const char* fmt, ...) {
    if (err == NULL || n == 0) return;
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(err, n, fmt, ap);
    va_end(ap);
}

/* ---- instantiation ---------------------------------------------------- */

static int instantiate(void* arg) {
    UnKernel* k = arg;
    un_set_resolving_memory(k->memory);
    m8_unkernelInstantiate(&k->instance, un_resolve);
    un_set_resolving_memory(NULL);
    return UN_OK;
}

static UnKernel* alloc_kernel(uint32_t pages, uint32_t max_pages) {
    UnKernel* k = calloc(1, sizeof *k);
    if (k == NULL) return NULL;
    k->irq_addr = UINT64_MAX;
    atomic_init(&k->irq_pending, 0);
    atomic_init(&k->ended, 0);
    k->memory = un_memory_new(pages, max_pages);
    if (k->memory == NULL) {
        free(k);
        return NULL;
    }
    return k;
}

int un_kernel_new(uint32_t pages, UnKernel** out) {
    UnKernel* k = alloc_kernel(pages, UN_KERNEL_MAX_PAGES);
    *out = k;
    if (k == NULL) return -1;
    k->bare = 1;
    return un_call_guarded(instantiate, k);
}

/* ---- guest entries ---------------------------------------------------- */

static void export_start(UnKernel* k) {
    m8_unkernelExport6_X5Fstart(&k->instance);
}

static void export_ret_from_fork(UnKernel* k, uint64_t prev, uint64_t next) {
    m8_unkernelExport13_retX5FfromX5Ffork(&k->instance, prev, next);
}

static void boot_entry(void* ctx) {
    UnKernel* k = ctx;
    un_kernel_fold_irqs(k); /* re-entry: before _start */
    k->start(k);
    /* un_guest_run treats a returning boot callback as UN_OK; JS: fatal. */
    un_guest_end(k->guest, UN_GUEST_FATAL, "_start returned");
}

static void ret_from_fork_entry(void* ctx, uint64_t prev, uint64_t next) {
    UnKernel* k = ctx;
    un_kernel_fold_irqs(k); /* re-entry: a fresh task */
    k->ret_from_fork(k, prev, next);
    /* Returning is handled by un_guest ("task returned from ret_from_fork"). */
}

static void drain_fold(void* ctx) {
    un_kernel_fold_irqs(ctx); /* re-entry: the wait hands back to the guest */
}

static void serial_raise(void* ctx) {
    un_kernel_raise(ctx, UN_IRQ_SERIAL);
}

static void vsock_raise(void* ctx) {
    un_kernel_raise(ctx, UN_IRQ_VSOCK);
}

static void vsock_timer_update(void* ctx) {
    UnKernel* k = ctx;
    if (k == NULL || atomic_load(&k->ended)) return;
    if (k->wait != NULL) un_wait_post_timer_update(k->wait);
}

static uint64_t vsock_next_timer(void* ctx) {
    UnKernel* k = ctx;
    if (k == NULL || k->vsock == NULL || atomic_load(&k->ended)) return UINT64_MAX;
    return un_vsock_next_timer_ns(k->vsock);
}

static int vsock_tick(void* ctx, uint64_t now_ns) {
    UnKernel* k = ctx;
    if (k == NULL || k->vsock == NULL || atomic_load(&k->ended)) return 0;
    int fired = un_vsock_tick(k->vsock, now_ns);
    if (fired) {
        /* Set UN_IRQ_VSOCK directly without un_wait_post_wakeup so poll_oneoff
         * records UN_WAKE_IO rather than UN_WAKE_HOST. */
        atomic_fetch_or_explicit(&k->irq_pending, UN_IRQ_VSOCK, memory_order_release);
    }
    return fired;
}

/* ---- create ----------------------------------------------------------- */

UnKernel* un_kernel_create(const UnKernelConfig* cfg_in, char* err, size_t err_len) {
    UnKernelConfig cfg = cfg_in ? *cfg_in : (UnKernelConfig){0};
    if (cfg.memory_mib == 0) cfg.memory_mib = UN_KERNEL_DEFAULT_MIB;
    if (cfg.stack_size == 0) cfg.stack_size = DEFAULT_STACK;
    if (cfg.headroom == 0) cfg.headroom = DEFAULT_HEADROOM;
    if (cfg.cols == 0 || cfg.rows == 0) {
        cfg.cols = 80;
        cfg.rows = 24;
    }

    /* pages = ceil(MiB * 2^20 / 65536), checked against the pinned ABI
     * before anything is mapped. */
    uint64_t pages = ((uint64_t)cfg.memory_mib * 1048576u + WASM_PAGE_SIZE - 1) / WASM_PAGE_SIZE;
    if (pages < UN_KERNEL_MIN_PAGES || pages > UN_KERNEL_MAX_PAGES) {
        errf(err, err_len, "memory: %u MiB is %llu pages; the kernel takes %u to %u", cfg.memory_mib,
             (unsigned long long)pages, UN_KERNEL_MIN_PAGES, UN_KERNEL_MAX_PAGES);
        return NULL;
    }
    /* Boot assets (task 4.6). has_disks follows the disks actually given. */
    UnBootOverrides ov = cfg.boot ? *cfg.boot : (UnBootOverrides){0};
    ov.has_disks = cfg.distro_path != NULL || cfg.overlay_path != NULL;
    UnBootConfig boot;
    un_boot_resolve(&ov, &boot);
    /* JS bootKernel (core.mjs:30283) refuses a distro with no initrd and no
     * cmdline before opening any disk: the generic disk cmdline would not
     * mount it. A generic disk alone (the overlay here) still takes that
     * default. Judged on the resolved initrd, as JS tests `!initrd`: none is
     * UN_INITRD_NONE, a custom one with NULL bytes, or a missing bundled one;
     * custom bytes, even zero-length, are present (a JS Uint8Array is
     * truthy). */
    if (cfg.distro_path != NULL && boot.initrd_data == NULL && ov.cmdline == NULL) {
        errf(err, err_len,
             "distro: the kernel has no initramfs to mount it (pass an initrd or a cmdline)");
        return NULL;
    }

    UnKernel* k = alloc_kernel((uint32_t)pages, (uint32_t)pages); /* JS: maximum = initial */
    if (k == NULL) {
        errf(err, err_len, "cannot allocate the kernel's memory (%u MiB)", cfg.memory_mib);
        return NULL;
    }
    /* The config is borrowed for this call only: keep no caller pointer. */
    k->cfg = cfg;
    k->cfg.distro_path = k->cfg.overlay_path = NULL;
    k->cfg.boot = NULL;
    k->start = export_start;
    k->ret_from_fork = export_ret_from_fork;

    k->boot = boot;
    /* A caller's initrd is read during boot (WASI keeps the pointer): copy
     * it. The bundled one is read-only data of the binary. The cmdline is
     * copied by un_wasi_new below. */
    if (!k->boot.using_bundled_initrd && k->boot.initrd_data != NULL && k->boot.initrd_len > 0) {
        k->initrd_copy = malloc(k->boot.initrd_len);
        if (k->initrd_copy == NULL) {
            errf(err, err_len, "cannot copy the initrd (%zu bytes)", k->boot.initrd_len);
            goto fail;
        }
        memcpy(k->initrd_copy, k->boot.initrd_data, k->boot.initrd_len);
        k->boot.initrd_data = k->initrd_copy;
    }

    k->wait = un_wait_new();
    k->wasi = k->wait ? un_wasi_new(k->boot.cmdline, k->wait) : NULL;
    k->block = un_block_new();
    k->serial = un_serial_new(0, serial_raise, k, NULL, NULL); /* no ports in N1 */
    k->vsock = un_vsock_new(!cfg.no_vsock, 0, vsock_raise, vsock_timer_update, k);
    if (k->wait == NULL || k->wasi == NULL || k->block == NULL || k->serial == NULL || k->vsock == NULL) {
        errf(err, err_len, "cannot allocate the kernel's hosts");
        goto fail;
    }
    if (k->boot.initrd_data != NULL && k->boot.initrd_len > 0
        && un_wasi_add_file(k->wasi, "initrd", k->boot.initrd_data, k->boot.initrd_len) != 0) {
        errf(err, err_len, "cannot add the initrd");
        goto fail;
    }
    un_wasi_set_console_size(k->wasi, cfg.cols, cfg.rows);
    if (cfg.distro_path != NULL && un_block_add_distro(k->block, cfg.distro_path) < 0) {
        errf(err, err_len, "%s: not a readable erofs or ext4 image", cfg.distro_path);
        goto fail;
    }
    if (cfg.overlay_path != NULL && un_block_add_overlay(k->block, cfg.overlay_path) < 0) {
        errf(err, err_len, "%s: cannot open the overlay disk", cfg.overlay_path);
        goto fail;
    }

    int reason = un_call_guarded(instantiate, k);
    if (reason != UN_OK) {
        errf(err, err_len, "instantiation trapped (reason %d)", reason);
        goto fail;
    }

    /* The IRQ word (JS: irqAddr = addr("wasm_host_irqs")). */
    uint64_t irq = *m8_unkernelExport14_wasmX5FhostX5Firqs(&k->instance);
    if (irq % 4 != 0 || irq > k->memory->size || k->memory->size - irq < 4) {
        errf(err, err_len, "wasm_host_irqs (0x%llx) is not a word inside memory", (unsigned long long)irq);
        goto fail;
    }
    k->irq_addr = irq;

    /* The initrd placement check, after instantiation (core.mjs:24653-24658):
     * the initrd sits at the top of memory, 4 KiB aligned, above _end + 32 MiB. */
    if (k->boot.initrd_data != NULL && k->boot.initrd_len > 0) {
        uint64_t mem = k->memory->size, len = k->boot.initrd_len;
        uint64_t end = *m8_unkernelExport4_X5Fend(&k->instance);
        uint64_t need_mib = (end + INITRD_GAP + len + 1048575) / 1048576 + 1; /* JS: ceil(...) + 1 */
        if (len > mem || (mem - len) / 4096 * 4096 < end + INITRD_GAP) {
            errf(err, err_len, "not enough memory for the %.1f MiB initrd (have %llu MiB, need at least %llu MiB)",
                 (double)len / 1048576.0, (unsigned long long)(mem / 1048576), (unsigned long long)need_mib);
            goto fail;
        }
    }

    un_wait_set_drain_cb(k->wait, drain_fold, k);
    un_wait_set_timer_cb(k->wait, vsock_next_timer, vsock_tick, k);
    k->guest = un_guest_new(cfg.stack_size, cfg.headroom, &k->instance.common.stackLimit, ret_from_fork_entry, k);
    if (k->guest == NULL) {
        errf(err, err_len, "cannot set up the guest's fibers");
        goto fail;
    }
    return k;

fail:
    un_kernel_free(k);
    return NULL;
}

/* ---- boot ------------------------------------------------------------- */

static void trim_into(char* dst, size_t cap, const char* src) {
    while (*src == ' ' || *src == '\n' || *src == '\r' || *src == '\t') src++;
    size_t n = strlen(src);
    while (n > 0 && (src[n - 1] == ' ' || src[n - 1] == '\n' || src[n - 1] == '\r' || src[n - 1] == '\t')) n--;
    if (n >= cap) n = cap - 1;
    memcpy(dst, src, n);
    dst[n] = 0;
}

int un_kernel_boot(UnKernel* k, UnKernelResult* r) {
    memset(r, 0, sizeof *r);
    if (k == NULL || k->bare || k->booted) {
        r->reason = UN_GUEST_FATAL;
        r->kind = UN_END_FATAL;
        snprintf(r->message, sizeof r->message, "this kernel cannot be booted (bare, or booted already)");
        return r->reason;
    }
    k->booted = 1;
    int reason = un_guest_run(k->guest, boot_entry, k);
    atomic_store(&k->ended, 1);
    if (k->vsock != NULL) un_vsock_shutdown(k->vsock);
    r->reason = reason;

    if (reason == UN_PROC_EXIT) {
        r->exit_code = un_last_exit_code();
        if (r->exit_code == 253) {
            /* JS WasiHost.exit: a panic, with the trimmed stderr as the reason. */
            char buf[sizeof r->message];
            size_t n = un_wasi_stderr_copy(k->wasi, buf, sizeof buf);
            buf[n < sizeof buf ? n : sizeof buf - 1] = 0;
            r->kind = UN_END_PANIC;
            trim_into(r->message, sizeof r->message, buf);
        } else {
            r->kind = UN_END_HALT;
            snprintf(r->message, sizeof r->message, "halt");
        }
    } else if (reason == UN_HOST_STOP) {
        r->kind = UN_END_STOPPED;
        snprintf(r->message, sizeof r->message, "stopped");
    } else if ((reason >= UN_TRAP_BASE && reason < UN_STACK_EXHAUSTED) || reason == UN_STACK_EXHAUSTED) {
        r->kind = UN_END_TRAP;
        snprintf(r->message, sizeof r->message, reason == UN_STACK_EXHAUSTED ? "stack exhausted" : "wasm trap %d",
                 reason - UN_TRAP_BASE);
    } else {
        r->kind = UN_END_FATAL;
        const char* m = reason == UN_GUEST_FATAL      ? un_guest_message(k->guest)
                        : reason == UN_UNEXPECTED_IMPORT ? un_last_unexpected_import()
                        : reason == UN_HOST_PANIC        ? "a host import panicked"
                                                         : "the guest ended without a reason";
        snprintf(r->message, sizeof r->message, "%s%s", reason == UN_UNEXPECTED_IMPORT ? "unexpected import " : "",
                 m ? m : "");
    }
    return reason;
}

/* ---- thread-safe host side -------------------------------------------- */

void un_kernel_raise(UnKernel* k, uint32_t mask) {
    if (k == NULL || mask == 0 || atomic_load(&k->ended)) return;
    atomic_fetch_or_explicit(&k->irq_pending, mask, memory_order_release);
    if (k->wait != NULL) un_wait_post_wakeup(k->wait);
}

int un_kernel_push_stdin(UnKernel* k, const uint8_t* data, size_t len) {
    if (k == NULL || k->wasi == NULL) return -1;
    if (len == 0) return 0; /* JS sendInput: nothing for empty input */
    int rc = un_wasi_push_stdin(k->wasi, data, len);
    if (rc == 0 && !atomic_load(&k->ended)) {
        atomic_fetch_or_explicit(&k->irq_pending, UN_IRQ_CONSOLE, memory_order_release);
        if (k->wait != NULL) un_wait_post_input(k->wait);
    }
    return rc;
}

size_t un_kernel_console_pending(UnKernel* k) {
    if (k == NULL || k->wasi == NULL) return 0;
    return un_wasi_console_pending(k->wasi);
}

size_t un_kernel_take_console(UnKernel* k, uint8_t* dst, size_t cap) {
    if (k == NULL || k->wasi == NULL) return 0;
    return un_wasi_take_console_out(k->wasi, dst, cap);
}

void un_kernel_set_output_cb(UnKernel* k, un_wasi_output_fn cb, void* ctx) {
    if (k == NULL || k->wasi == NULL) return;
    un_wasi_set_output_cb(k->wasi, cb, ctx);
}

#ifdef UN_APP_TEST_HOOKS
int un_kernel_push_console_out(UnKernel* k, const uint8_t* data, size_t len) {
    if (k == NULL || k->wasi == NULL) return -1;
    return un_wasi_push_console_out(k->wasi, data, len);
}
#endif

void un_kernel_wait_current(UnKernel* k, UnWaitRecord* out) {
    un_wait_current(k ? k->wait : NULL, out);
}

int un_kernel_wait_watch(UnKernel* k, uint64_t id) {
    return un_wait_watch(k ? k->wait : NULL, id);
}

int un_kernel_wait_watched(UnKernel* k, uint64_t id, UnWaitRecord* out) {
    return un_wait_watched(k ? k->wait : NULL, id, out);
}

void un_kernel_set_console_size(UnKernel* k, uint32_t cols, uint32_t rows) {
    if (k == NULL || k->wasi == NULL) return;
    /* JS setConsoleSize: clamp to 65535, ignore 0 and no change. */
    if (cols > 65535) cols = 65535;
    if (rows > 65535) rows = 65535;
    uint32_t size = rows << 16 | cols;
    if (cols == 0 || rows == 0 || size == un_wasi_console_size(k->wasi)) return;
    un_wasi_set_console_size(k->wasi, cols, rows);
    un_kernel_raise(k, UN_IRQ_CONSOLE);
}

void un_kernel_request_end(UnKernel* k) {
    if (k != NULL && k->wait != NULL) un_wait_request_end(k->wait, UN_HOST_STOP);
}

UnVsock* un_kernel_vsock(UnKernel* k) {
    return k ? k->vsock : NULL;
}

void un_kernel_free(UnKernel* k) {
    if (k == NULL) return;
    if (k->vsock != NULL) {
        un_vsock_detach_callbacks(k->vsock);
        un_vsock_shutdown(k->vsock);
        un_vsock_release(k->vsock);
    }
    un_guest_free(k->guest);
    un_serial_free(k->serial);
    un_block_free(k->block);
    un_wasi_free(k->wasi);
    un_wait_free(k->wait);
    m8_unkernelFreeInstance(&k->instance);
    un_memory_free(k->memory);
    free(k->initrd_copy);
    free(k);
}

/* ---- introspection and G1 entry points -------------------------------- */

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

uint32_t un_kernel_irq_word(UnKernel* k) {
    if (k == NULL || k->irq_addr == UINT64_MAX) return 0;
    uint32_t v;
    memcpy(&v, k->memory->data + k->irq_addr, 4);
    return v;
}

static int kernel_start(void* arg) {
    UnKernel* k = arg;
    m8_unkernelExport6_X5Fstart(&k->instance);
    return UN_OK;
}

/* Enters a bare kernel at _start: every import ends the run, so this
 * returns UN_UNEXPECTED_IMPORT naming the first import the kernel calls. */
int un_kernel_run_start(UnKernel* k) {
    return un_call_guarded(kernel_start, k);
}

uintptr_t* un_kernel_limit_slot(UnKernel* k) {
    return &k->instance.common.stackLimit;
}

void un_kernel_start_unguarded(UnKernel* k) {
    m8_unkernelExport6_X5Fstart(&k->instance);
}
