/* The kernel's import table (design D2, D3, D8): all 83 function imports of
 * the pinned unkernel.wasm, by w2c2's `-m` names. unkernel.h declares each
 * one, so a wrong signature does not compile, and the generated code
 * references each one, so a missing import does not link.
 *
 * Every entry:
 *  - in a bare kernel (un_kernel_new), ends the run with
 *    UN_UNEXPECTED_IMPORT naming the import by its w2c2 name (__func__), as
 *    the G1 stubs did;
 *  - otherwise calls its host with the guest memory, then folds pending IRQ
 *    bits into the guest's word before returning to the guest
 *    (un_kernel_fold_irqs; see also the re-entry points in un_kernel.c).
 *
 * Grouping: 13 WASI imports to un_wasi / un_wait; wasm_switch_to to
 * un_guest; block (3) and serial (8) to their modules; console_size,
 * snapshot_point and dump_stacktrace here; the remaining 55 to un_absent
 * (task 4.4). 13 + 1 + 3 + 8 + 3 + 55 = 83. */
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#include "un_absent.h"
#include "un_host.h"
#include "un_kernel_internal.h"

#define MEM(k) (k)->memory->data, (size_t)(k)->memory->size

static inline UnKernel* BARE(wasmModuleInstance* i, const char* name) {
    UnKernel* k = un_k(i);
    if (k->bare) un_unexpected_import(i, name);
    return k;
}

/* JS writes `new Error().stack`, truncated to max - 1 bytes, then a NUL.
 * The native host has no guest-visible stack text; it writes a fixed one.
 * A buffer outside memory (where JS would throw) writes nothing. */
static void dump_stacktrace(UnKernel* k, U64 buf, U64 max) {
    static const char text[] = "(native host: no stack trace)";
    if (max == 0) return;
    uint64_t n = sizeof text - 1 < max - 1 ? sizeof text - 1 : max - 1;
    uint64_t size = k->memory->size;
    if (buf > size || size - buf < n + 1) return;
    memcpy(k->memory->data + buf, text, (size_t)n);
    k->memory->data[buf + n] = 0;
}

/* unkernel.wasm_switch_to */
U64 m8_unkernelImport8_unkernel14_wasmX5FswitchX5Fto(wasmModuleInstance* i, U64 a1, U64 a2, U32 a3, U32 a4) {
    UnKernel* k = BARE(i, __func__);
    /* Safe point for a stop request; then fold for the task that runs
    * next if it is a parked one resuming here (a fresh task folds in
    * ret_from_fork_entry). */
    un_wait_safe_point(k->wait);
    U64 r = un_wasm_switch_to(k->guest, a1, a2, a3, a4);
    un_kernel_fold_irqs(k); /* re-entry: this task resumed */
    return r;
}

/* unkernel.wasm_snapshot_point */
U32 m8_unkernelImport8_unkernel19_wasmX5FsnapshotX5Fpoint(wasmModuleInstance* i, U32 a1, U64 a2, U64 a3, U64 a4) {
    UnKernel* k = BARE(i, __func__);
    (void)a1; (void)a2; (void)a3; (void)a4;
    /* JS snapshotPoint with no snapshot requested (N1 has none). */
    un_kernel_fold_irqs(k);
    return (U32)-16;
}

/* wasi_snapshot_preview1.random_get */
U32 m8_unkernelImport22_wasiX5FsnapshotX5Fpreview110_randomX5Fget(wasmModuleInstance* i, U32 a1, U32 a2) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_wasi_random_get(MEM(k), a1, a2);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_dump_stacktrace */
void m8_unkernelImport8_unkernel20_wasmX5FdumpX5Fstacktrace(wasmModuleInstance* i, U64 a1, U64 a2) {
    UnKernel* k = BARE(i, __func__);
    dump_stacktrace(k, a1, a2);
    un_kernel_fold_irqs(k);
}

/* wasi_snapshot_preview1.clock_time_get */
U32 m8_unkernelImport22_wasiX5FsnapshotX5Fpreview114_clockX5FtimeX5Fget(wasmModuleInstance* i, U32 a1, U64 a2, U32 a3) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_wasi_clock_time_get(k->wasi, MEM(k), a1, a2, a3);
    un_kernel_fold_irqs(k);
    return r;
}

/* wasi_snapshot_preview1.proc_exit */
void m8_unkernelImport22_wasiX5FsnapshotX5Fpreview19_procX5Fexit(wasmModuleInstance* i, U32 a1) {
    UnKernel* k = BARE(i, __func__);
    un_proc_exit(k->wait, a1);
}

/* wasi_snapshot_preview1.fd_write */
U32 m8_unkernelImport22_wasiX5FsnapshotX5Fpreview18_fdX5Fwrite(wasmModuleInstance* i, U32 a1, U32 a2, U32 a3, U32 a4) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_wasi_fd_write(k->wasi, MEM(k), a1, a2, a3, a4);
    un_kernel_fold_irqs(k);
    return r;
}

/* wasi_snapshot_preview1.fd_read */
U32 m8_unkernelImport22_wasiX5FsnapshotX5Fpreview17_fdX5Fread(wasmModuleInstance* i, U32 a1, U32 a2, U32 a3, U32 a4) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_wasi_fd_read(k->wasi, MEM(k), a1, a2, a3, a4);
    un_kernel_fold_irqs(k);
    return r;
}

/* wasi_snapshot_preview1.poll_oneoff */
U32 m8_unkernelImport22_wasiX5FsnapshotX5Fpreview111_pollX5Foneoff(wasmModuleInstance* i, U32 a1, U32 a2, U32 a3, U32 a4) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_poll_oneoff(k->wait, MEM(k), a1, a2, a3, a4);
    un_kernel_fold_irqs(k);
    return r;
}

/* wasi_snapshot_preview1.sched_yield */
U32 m8_unkernelImport22_wasiX5FsnapshotX5Fpreview111_schedX5Fyield(wasmModuleInstance* i) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_sched_yield(k->wait);
    un_kernel_fold_irqs(k);
    return r;
}

/* wasi_snapshot_preview1.args_sizes_get */
U32 m8_unkernelImport22_wasiX5FsnapshotX5Fpreview114_argsX5FsizesX5Fget(wasmModuleInstance* i, U32 a1, U32 a2) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_wasi_args_sizes_get(k->wasi, MEM(k), a1, a2);
    un_kernel_fold_irqs(k);
    return r;
}

/* wasi_snapshot_preview1.args_get */
U32 m8_unkernelImport22_wasiX5FsnapshotX5Fpreview18_argsX5Fget(wasmModuleInstance* i, U32 a1, U32 a2) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_wasi_args_get(k->wasi, MEM(k), a1, a2);
    un_kernel_fold_irqs(k);
    return r;
}

/* wasi_snapshot_preview1.fd_prestat_get */
U32 m8_unkernelImport22_wasiX5FsnapshotX5Fpreview114_fdX5FprestatX5Fget(wasmModuleInstance* i, U32 a1, U32 a2) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_wasi_fd_prestat_get(k->wasi, MEM(k), a1, a2);
    un_kernel_fold_irqs(k);
    return r;
}

/* wasi_snapshot_preview1.path_open */
U32 m8_unkernelImport22_wasiX5FsnapshotX5Fpreview19_pathX5Fopen(wasmModuleInstance* i, U32 a1, U32 a2, U32 a3, U32 a4, U32 a5, U64 a6, U64 a7, U32 a8, U32 a9) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_wasi_path_open(k->wasi, MEM(k), a1, a2, a3, a4, a5, a6, a7, a8, a9);
    un_kernel_fold_irqs(k);
    return r;
}

/* wasi_snapshot_preview1.fd_close */
U32 m8_unkernelImport22_wasiX5FsnapshotX5Fpreview18_fdX5Fclose(wasmModuleInstance* i, U32 a1) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_wasi_fd_close(k->wasi, a1);
    un_kernel_fold_irqs(k);
    return r;
}

/* wasi_snapshot_preview1.fd_filestat_get */
U32 m8_unkernelImport22_wasiX5FsnapshotX5Fpreview115_fdX5FfilestatX5Fget(wasmModuleInstance* i, U32 a1, U32 a2) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_wasi_fd_filestat_get(k->wasi, MEM(k), a1, a2);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_fb_init */
U64 m8_unkernelImport8_unkernel19_wasmX5FdriverX5FfbX5Finit(wasmModuleInstance* i) {
    UnKernel* k = BARE(i, __func__);
    U64 r = un_absent_wasm_driver_fb_init(i);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_fb_mode */
U32 m8_unkernelImport8_unkernel19_wasmX5FdriverX5FfbX5Fmode(wasmModuleInstance* i) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_absent_wasm_driver_fb_mode(i);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_fb_attach */
U32 m8_unkernelImport8_unkernel21_wasmX5FdriverX5FfbX5Fattach(wasmModuleInstance* i, U64 a1, U32 a2, U32 a3, U32 a4, U32 a5) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_absent_wasm_driver_fb_attach(i, a1, a2, a3, a4, a5);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_virtio_init */
U32 m8_unkernelImport8_unkernel23_wasmX5FdriverX5FvirtioX5Finit(wasmModuleInstance* i, U32 a1) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_absent_wasm_driver_virtio_init(i, a1);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_virtio_features */
U64 m8_unkernelImport8_unkernel27_wasmX5FdriverX5FvirtioX5Ffeatures(wasmModuleInstance* i, U32 a1) {
    UnKernel* k = BARE(i, __func__);
    U64 r = un_absent_wasm_driver_virtio_features(i, a1);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_virtio_set_features */
U32 m8_unkernelImport8_unkernel31_wasmX5FdriverX5FvirtioX5FsetX5Ffeatures(wasmModuleInstance* i, U32 a1, U64 a2) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_absent_wasm_driver_virtio_set_features(i, a1, a2);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_virtio_config */
void m8_unkernelImport8_unkernel25_wasmX5FdriverX5FvirtioX5Fconfig(wasmModuleInstance* i, U32 a1, U32 a2, U64 a3, U32 a4, U32 a5) {
    UnKernel* k = BARE(i, __func__);
    un_absent_wasm_driver_virtio_config(i, a1, a2, a3, a4, a5);
    un_kernel_fold_irqs(k);
}

/* unkernel.wasm_driver_virtio_status */
void m8_unkernelImport8_unkernel25_wasmX5FdriverX5FvirtioX5Fstatus(wasmModuleInstance* i, U32 a1, U32 a2) {
    UnKernel* k = BARE(i, __func__);
    un_absent_wasm_driver_virtio_status(i, a1, a2);
    un_kernel_fold_irqs(k);
}

/* unkernel.wasm_driver_virtio_queue_max */
U32 m8_unkernelImport8_unkernel28_wasmX5FdriverX5FvirtioX5FqueueX5Fmax(wasmModuleInstance* i, U32 a1, U32 a2) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_absent_wasm_driver_virtio_queue_max(i, a1, a2);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_virtio_queue_set */
U32 m8_unkernelImport8_unkernel28_wasmX5FdriverX5FvirtioX5FqueueX5Fset(wasmModuleInstance* i, U32 a1, U32 a2, U32 a3, U64 a4, U64 a5, U64 a6) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_absent_wasm_driver_virtio_queue_set(i, a1, a2, a3, a4, a5, a6);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_virtio_interrupt */
U32 m8_unkernelImport8_unkernel28_wasmX5FdriverX5FvirtioX5Finterrupt(wasmModuleInstance* i, U32 a1) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_absent_wasm_driver_virtio_interrupt(i, a1);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_virtio_notify */
void m8_unkernelImport8_unkernel25_wasmX5FdriverX5FvirtioX5Fnotify(wasmModuleInstance* i, U32 a1, U32 a2) {
    UnKernel* k = BARE(i, __func__);
    un_absent_wasm_driver_virtio_notify(i, a1, a2);
    un_kernel_fold_irqs(k);
}

/* unkernel.wasm_driver_console_size */
U32 m8_unkernelImport8_unkernel24_wasmX5FdriverX5FconsoleX5Fsize(wasmModuleInstance* i) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_wasi_console_size(k->wasi);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_serial_init */
U32 m8_unkernelImport8_unkernel23_wasmX5FdriverX5FserialX5Finit(wasmModuleInstance* i) {
    UnKernel* k = BARE(i, __func__);
    U32 r = (U32)un_serial_init(k->serial);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_serial_set_signals */
void m8_unkernelImport8_unkernel30_wasmX5FdriverX5FserialX5FsetX5Fsignals(wasmModuleInstance* i, U32 a1, U32 a2) {
    UnKernel* k = BARE(i, __func__);
    un_serial_set_signals(k->serial, a1, a2);
    un_kernel_fold_irqs(k);
}

/* unkernel.wasm_driver_serial_status */
U32 m8_unkernelImport8_unkernel25_wasmX5FdriverX5FserialX5Fstatus(wasmModuleInstance* i, U32 a1) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_serial_status(k->serial, a1);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_serial_read */
U32 m8_unkernelImport8_unkernel23_wasmX5FdriverX5FserialX5Fread(wasmModuleInstance* i, U32 a1, U64 a2, U32 a3) {
    UnKernel* k = BARE(i, __func__);
    U32 r = (U32)un_serial_read(k->serial, MEM(k), a1, a2, (int32_t)a3);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_serial_write */
U32 m8_unkernelImport8_unkernel24_wasmX5FdriverX5FserialX5Fwrite(wasmModuleInstance* i, U32 a1, U64 a2, U32 a3) {
    UnKernel* k = BARE(i, __func__);
    U32 r = (U32)un_serial_write(k->serial, MEM(k), a1, a2, (int32_t)a3);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_serial_open */
U32 m8_unkernelImport8_unkernel23_wasmX5FdriverX5FserialX5Fopen(wasmModuleInstance* i, U32 a1) {
    UnKernel* k = BARE(i, __func__);
    U32 r = (U32)un_serial_open(k->serial, a1);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_serial_close */
void m8_unkernelImport8_unkernel24_wasmX5FdriverX5FserialX5Fclose(wasmModuleInstance* i, U32 a1) {
    UnKernel* k = BARE(i, __func__);
    un_serial_close(k->serial, a1);
    un_kernel_fold_irqs(k);
}

/* unkernel.wasm_driver_serial_config */
void m8_unkernelImport8_unkernel25_wasmX5FdriverX5FserialX5Fconfig(wasmModuleInstance* i, U32 a1, U32 a2, U32 a3) {
    UnKernel* k = BARE(i, __func__);
    un_serial_config(k->serial, a1, a2, a3);
    un_kernel_fold_irqs(k);
}

/* unkernel.wasm_driver_block_info */
U32 m8_unkernelImport8_unkernel22_wasmX5FdriverX5FblockX5Finfo(wasmModuleInstance* i, U32 a1, U64 a2) {
    UnKernel* k = BARE(i, __func__);
    U32 r = (U32)un_block_info(k->block, MEM(k), a1, a2);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_block_reap */
U64 m8_unkernelImport8_unkernel22_wasmX5FdriverX5FblockX5Freap(wasmModuleInstance* i) {
    UnKernel* k = BARE(i, __func__);
    U64 r = un_block_reap(k->block);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_block_submit */
U32 m8_unkernelImport8_unkernel24_wasmX5FdriverX5FblockX5Fsubmit(wasmModuleInstance* i, U64 a1) {
    UnKernel* k = BARE(i, __func__);
    U32 r = (U32)un_block_submit(k->block, MEM(k), a1);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_shm_init */
U32 m8_unkernelImport8_unkernel20_wasmX5FdriverX5FshmX5Finit(wasmModuleInstance* i, U32 a1) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_absent_wasm_driver_shm_init(i, a1);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_shm_request */
U32 m8_unkernelImport8_unkernel23_wasmX5FdriverX5FshmX5Frequest(wasmModuleInstance* i, U64 a1, U32 a2) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_absent_wasm_driver_shm_request(i, a1, a2);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_shm_reply */
void m8_unkernelImport8_unkernel21_wasmX5FdriverX5FshmX5Freply(wasmModuleInstance* i, U32 a1, U32 a2) {
    UnKernel* k = BARE(i, __func__);
    un_absent_wasm_driver_shm_reply(i, a1, a2);
    un_kernel_fold_irqs(k);
}

/* unkernel.wasm_driver_shm_detach */
void m8_unkernelImport8_unkernel22_wasmX5FdriverX5FshmX5Fdetach(wasmModuleInstance* i, U32 a1) {
    UnKernel* k = BARE(i, __func__);
    un_absent_wasm_driver_shm_detach(i, a1);
    un_kernel_fold_irqs(k);
}

/* unkernel.wasm_driver_shm_attach */
void m8_unkernelImport8_unkernel22_wasmX5FdriverX5FshmX5Fattach(wasmModuleInstance* i, U32 a1, U32 a2, U32 a3, U64 a4, U64 a5, U32 a6) {
    UnKernel* k = BARE(i, __func__);
    un_absent_wasm_driver_shm_attach(i, a1, a2, a3, a4, a5, a6);
    un_kernel_fold_irqs(k);
}

/* unkernel.wasm_driver_net_init */
U64 m8_unkernelImport8_unkernel20_wasmX5FdriverX5FnetX5Finit(wasmModuleInstance* i, U64 a1) {
    UnKernel* k = BARE(i, __func__);
    U64 r = un_absent_wasm_driver_net_init(i, a1);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_net_rx_len */
U64 m8_unkernelImport8_unkernel22_wasmX5FdriverX5FnetX5FrxX5Flen(wasmModuleInstance* i) {
    UnKernel* k = BARE(i, __func__);
    U64 r = un_absent_wasm_driver_net_rx_len(i);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_net_recv */
U64 m8_unkernelImport8_unkernel20_wasmX5FdriverX5FnetX5Frecv(wasmModuleInstance* i, U64 a1, U64 a2) {
    UnKernel* k = BARE(i, __func__);
    U64 r = un_absent_wasm_driver_net_recv(i, a1, a2);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_net_send */
U64 m8_unkernelImport8_unkernel20_wasmX5FdriverX5FnetX5Fsend(wasmModuleInstance* i, U64 a1, U64 a2) {
    UnKernel* k = BARE(i, __func__);
    U64 r = un_absent_wasm_driver_net_send(i, a1, a2);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_usb_init */
U32 m8_unkernelImport8_unkernel20_wasmX5FdriverX5FusbX5Finit(wasmModuleInstance* i) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_absent_wasm_driver_usb_init(i);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_usb_port */
U32 m8_unkernelImport8_unkernel20_wasmX5FdriverX5FusbX5Fport(wasmModuleInstance* i, U32 a1) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_absent_wasm_driver_usb_port(i, a1);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_usb_cancel */
void m8_unkernelImport8_unkernel22_wasmX5FdriverX5FusbX5Fcancel(wasmModuleInstance* i, U32 a1) {
    UnKernel* k = BARE(i, __func__);
    un_absent_wasm_driver_usb_cancel(i, a1);
    un_kernel_fold_irqs(k);
}

/* unkernel.wasm_driver_usb_port_op */
U32 m8_unkernelImport8_unkernel23_wasmX5FdriverX5FusbX5FportX5Fop(wasmModuleInstance* i, U32 a1, U32 a2) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_absent_wasm_driver_usb_port_op(i, a1, a2);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_usb_reap */
U32 m8_unkernelImport8_unkernel20_wasmX5FdriverX5FusbX5Freap(wasmModuleInstance* i, U64 a1, U32 a2) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_absent_wasm_driver_usb_reap(i, a1, a2);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_usb_changed */
U32 m8_unkernelImport8_unkernel23_wasmX5FdriverX5FusbX5Fchanged(wasmModuleInstance* i) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_absent_wasm_driver_usb_changed(i);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_usb_submit */
U32 m8_unkernelImport8_unkernel22_wasmX5FdriverX5FusbX5Fsubmit(wasmModuleInstance* i, U64 a1) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_absent_wasm_driver_usb_submit(i, a1);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_input_init */
U64 m8_unkernelImport8_unkernel22_wasmX5FdriverX5FinputX5Finit(wasmModuleInstance* i) {
    UnKernel* k = BARE(i, __func__);
    U64 r = un_absent_wasm_driver_input_init(i);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_input_read */
U64 m8_unkernelImport8_unkernel22_wasmX5FdriverX5FinputX5Fread(wasmModuleInstance* i, U64 a1, U64 a2) {
    UnKernel* k = BARE(i, __func__);
    U64 r = un_absent_wasm_driver_input_read(i, a1, a2);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_input_state */
void m8_unkernelImport8_unkernel23_wasmX5FdriverX5FinputX5Fstate(wasmModuleInstance* i, U32 a1) {
    UnKernel* k = BARE(i, __func__);
    un_absent_wasm_driver_input_state(i, a1);
    un_kernel_fold_irqs(k);
}

/* unkernel.wasm_driver_camera_init */
U64 m8_unkernelImport8_unkernel23_wasmX5FdriverX5FcameraX5Finit(wasmModuleInstance* i) {
    UnKernel* k = BARE(i, __func__);
    U64 r = un_absent_wasm_driver_camera_init(i);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_camera_frame */
U64 m8_unkernelImport8_unkernel24_wasmX5FdriverX5FcameraX5Fframe(wasmModuleInstance* i, U64 a1, U64 a2, U64 a3, U64 a4) {
    UnKernel* k = BARE(i, __func__);
    U64 r = un_absent_wasm_driver_camera_frame(i, a1, a2, a3, a4);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_camera_stream */
void m8_unkernelImport8_unkernel25_wasmX5FdriverX5FcameraX5Fstream(wasmModuleInstance* i, U32 a1, U32 a2, U32 a3, U32 a4, U32 a5, U32 a6, U32 a7) {
    UnKernel* k = BARE(i, __func__);
    un_absent_wasm_driver_camera_stream(i, a1, a2, a3, a4, a5, a6, a7);
    un_kernel_fold_irqs(k);
}

/* unkernel.wasm_driver_bt_init */
U32 m8_unkernelImport8_unkernel19_wasmX5FdriverX5FbtX5Finit(wasmModuleInstance* i) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_absent_wasm_driver_bt_init(i);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_bt_status */
U32 m8_unkernelImport8_unkernel21_wasmX5FdriverX5FbtX5Fstatus(wasmModuleInstance* i) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_absent_wasm_driver_bt_status(i);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_bt_info */
U32 m8_unkernelImport8_unkernel19_wasmX5FdriverX5FbtX5Finfo(wasmModuleInstance* i, U32 a1) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_absent_wasm_driver_bt_info(i, a1);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_bt_rx_len */
U32 m8_unkernelImport8_unkernel21_wasmX5FdriverX5FbtX5FrxX5Flen(wasmModuleInstance* i, U32 a1) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_absent_wasm_driver_bt_rx_len(i, a1);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_bt_recv */
U32 m8_unkernelImport8_unkernel19_wasmX5FdriverX5FbtX5Frecv(wasmModuleInstance* i, U32 a1, U64 a2, U32 a3) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_absent_wasm_driver_bt_recv(i, a1, a2, a3);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_bt_open */
U32 m8_unkernelImport8_unkernel19_wasmX5FdriverX5FbtX5Fopen(wasmModuleInstance* i, U32 a1) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_absent_wasm_driver_bt_open(i, a1);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_bt_close */
void m8_unkernelImport8_unkernel20_wasmX5FdriverX5FbtX5Fclose(wasmModuleInstance* i, U32 a1) {
    UnKernel* k = BARE(i, __func__);
    un_absent_wasm_driver_bt_close(i, a1);
    un_kernel_fold_irqs(k);
}

/* unkernel.wasm_driver_bt_send */
U32 m8_unkernelImport8_unkernel19_wasmX5FdriverX5FbtX5Fsend(wasmModuleInstance* i, U32 a1, U64 a2, U32 a3) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_absent_wasm_driver_bt_send(i, a1, a2, a3);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_sound_init */
U64 m8_unkernelImport8_unkernel22_wasmX5FdriverX5FsoundX5Finit(wasmModuleInstance* i) {
    UnKernel* k = BARE(i, __func__);
    U64 r = un_absent_wasm_driver_sound_init(i);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_sound_capture_event */
void m8_unkernelImport8_unkernel31_wasmX5FdriverX5FsoundX5FcaptureX5Fevent(wasmModuleInstance* i, U32 a1, U32 a2, U32 a3, U32 a4) {
    UnKernel* k = BARE(i, __func__);
    un_absent_wasm_driver_sound_capture_event(i, a1, a2, a3, a4);
    un_kernel_fold_irqs(k);
}

/* unkernel.wasm_driver_sound_event */
void m8_unkernelImport8_unkernel23_wasmX5FdriverX5FsoundX5Fevent(wasmModuleInstance* i, U32 a1, U32 a2, U32 a3, U32 a4) {
    UnKernel* k = BARE(i, __func__);
    un_absent_wasm_driver_sound_event(i, a1, a2, a3, a4);
    un_kernel_fold_irqs(k);
}

/* unkernel.wasm_driver_sound_read */
U64 m8_unkernelImport8_unkernel22_wasmX5FdriverX5FsoundX5Fread(wasmModuleInstance* i, U64 a1, U64 a2) {
    UnKernel* k = BARE(i, __func__);
    U64 r = un_absent_wasm_driver_sound_read(i, a1, a2);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_sound_write */
U64 m8_unkernelImport8_unkernel23_wasmX5FdriverX5FsoundX5Fwrite(wasmModuleInstance* i, U64 a1, U64 a2) {
    UnKernel* k = BARE(i, __func__);
    U64 r = un_absent_wasm_driver_sound_write(i, a1, a2);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_vsock_init */
U32 m8_unkernelImport8_unkernel22_wasmX5FdriverX5FvsockX5Finit(wasmModuleInstance* i, U32 a1, U32 a2) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_vsock_init(k->vsock, a1, a2);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_vsock_send */
U32 m8_unkernelImport8_unkernel22_wasmX5FdriverX5FvsockX5Fsend(wasmModuleInstance* i, U64 a1, U64 a2, U32 a3) {
    UnKernel* k = BARE(i, __func__);
    int raised = 0;
    U32 r = un_vsock_send(k->vsock, MEM(k), a1, a2, a3, &raised);
    if (raised && !atomic_load(&k->ended)) {
        atomic_fetch_or_explicit(&k->irq_pending, UN_IRQ_VSOCK, memory_order_release);
    }
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_vsock_rx_len */
U32 m8_unkernelImport8_unkernel24_wasmX5FdriverX5FvsockX5FrxX5Flen(wasmModuleInstance* i) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_vsock_rx_len(k->vsock);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.wasm_driver_vsock_recv */
U32 m8_unkernelImport8_unkernel22_wasmX5FdriverX5FvsockX5Frecv(wasmModuleInstance* i, U64 a1, U32 a2) {
    UnKernel* k = BARE(i, __func__);
    uint32_t out_len = 0;
    int rc = un_vsock_recv(k->vsock, MEM(k), a1, a2, &out_len);
    if (rc < 0) {
        un_guest_end(k->guest, UN_GUEST_FATAL, "wasm_driver_vsock_recv: buffer out of bounds");
    }
    un_kernel_fold_irqs(k);
    return out_len;
}

/* unkernel.wasm_driver_vsock_keep */
U32 m8_unkernelImport8_unkernel22_wasmX5FdriverX5FvsockX5Fkeep(wasmModuleInstance* i, U32 a1, U32 a2) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_vsock_keep(k->vsock, a1, a2);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.kw_host_jit_caps */
U32 m8_unkernelImport8_unkernel16_kwX5FhostX5FjitX5Fcaps(wasmModuleInstance* i) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_absent_kw_host_jit_caps(i);
    un_kernel_fold_irqs(k);
    return r;
}

/* unkernel.kw_host_jit_free */
void m8_unkernelImport8_unkernel16_kwX5FhostX5FjitX5Ffree(wasmModuleInstance* i, U32 a1) {
    UnKernel* k = BARE(i, __func__);
    un_absent_kw_host_jit_free(i, a1);
    un_kernel_fold_irqs(k);
}

/* unkernel.kw_host_jit_compile */
U32 m8_unkernelImport8_unkernel19_kwX5FhostX5FjitX5Fcompile(wasmModuleInstance* i, U64 a1, U64 a2, U32 a3, U32 a4) {
    UnKernel* k = BARE(i, __func__);
    U32 r = un_absent_kw_host_jit_compile(i, a1, a2, a3, a4);
    un_kernel_fold_irqs(k);
    return r;
}

