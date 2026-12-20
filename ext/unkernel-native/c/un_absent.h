/* Absent/disabled device kernel imports (design D8, task 4.4).
 *
 * Pure C (no Rust frames on kernel fibers, design D2). Ports the pinned JS
 * host's (`node-project/node_modules/unkernel/dist/_chunks/core.mjs`)
 * absent-device probe contract across all 55 non-core imports: fb (3),
 * usb (7), input (3), camera (3), bt (8), sound (5), shm (5), net (4),
 * vsock (5, until task 4.3), virtio (9), and JIT off (3).
 *
 * Deliberate exception to the plan's throw-on-unexpected-call rule for calls
 * made after a failed `*_init` probe: these adapters never dereference guest
 * memory, returning the disabled error or acting as a no-op instead (in
 * particular `usb_submit` returns -19 without reading the descriptor,
 * `shm_attach` is a no-op without reading the page list, and `fb_attach`
 * returns 0).
 *
 * Each function has the exact wasm signature from `vendor/unkernel.wasm`
 * (`i32` -> `uint32_t`, `i64` -> `uint64_t`) preceded by `wasmModuleInstance*`. */
#ifndef UN_ABSENT_H
#define UN_ABSENT_H

#include <stdint.h>

#include "w2c2_base.h"

/* ---- fb (DisplayHost, enabled: false; core.mjs:11807-11843) ----------- */
uint64_t un_absent_wasm_driver_fb_init(wasmModuleInstance* instance);
uint32_t un_absent_wasm_driver_fb_mode(wasmModuleInstance* instance);
uint32_t un_absent_wasm_driver_fb_attach(
    wasmModuleInstance* instance,
    uint64_t pixels,
    uint32_t width,
    uint32_t height,
    uint32_t stride,
    uint32_t format
);

/* ---- usb (UsbDevice, ports: 0; core.mjs:6744-6848) -------------------- */
uint32_t un_absent_wasm_driver_usb_init(wasmModuleInstance* instance);
uint32_t un_absent_wasm_driver_usb_port(wasmModuleInstance* instance, uint32_t slot);
void un_absent_wasm_driver_usb_cancel(wasmModuleInstance* instance, uint32_t id);
uint32_t un_absent_wasm_driver_usb_port_op(wasmModuleInstance* instance, uint32_t slot, uint32_t op);
uint32_t un_absent_wasm_driver_usb_reap(wasmModuleInstance* instance, uint64_t ptr, uint32_t max);
uint32_t un_absent_wasm_driver_usb_changed(wasmModuleInstance* instance);
uint32_t un_absent_wasm_driver_usb_submit(wasmModuleInstance* instance, uint64_t ptr);

/* ---- input (InputHost, enabled: false; core.mjs:21370-21400) ---------- */
uint64_t un_absent_wasm_driver_input_init(wasmModuleInstance* instance);
uint64_t un_absent_wasm_driver_input_read(wasmModuleInstance* instance, uint64_t buf, uint64_t max);
void un_absent_wasm_driver_input_state(wasmModuleInstance* instance, uint32_t mask);

/* ---- camera (CameraHost, enabled: false; core.mjs:3201-3240) ---------- */
uint64_t un_absent_wasm_driver_camera_init(wasmModuleInstance* instance);
uint64_t un_absent_wasm_driver_camera_frame(
    wasmModuleInstance* instance,
    uint64_t buf,
    uint64_t bytes,
    uint64_t idp,
    uint64_t chunkp
);
void un_absent_wasm_driver_camera_stream(
    wasmModuleInstance* instance,
    uint32_t fourcc,
    uint32_t width,
    uint32_t height,
    uint32_t num,
    uint32_t den,
    uint32_t bitrate,
    uint32_t gop
);

/* ---- bt (BluetoothDevice, enabled: false; core.mjs:6170-6229) --------- */
uint32_t un_absent_wasm_driver_bt_init(wasmModuleInstance* instance);
uint32_t un_absent_wasm_driver_bt_status(wasmModuleInstance* instance);
uint32_t un_absent_wasm_driver_bt_info(wasmModuleInstance* instance, uint32_t id);
uint32_t un_absent_wasm_driver_bt_rx_len(wasmModuleInstance* instance, uint32_t id);
uint32_t un_absent_wasm_driver_bt_recv(wasmModuleInstance* instance, uint32_t id, uint64_t buf, uint32_t max);
uint32_t un_absent_wasm_driver_bt_open(wasmModuleInstance* instance, uint32_t id);
void un_absent_wasm_driver_bt_close(wasmModuleInstance* instance, uint32_t id);
uint32_t un_absent_wasm_driver_bt_send(wasmModuleInstance* instance, uint32_t id, uint64_t buf, uint32_t len);

/* ---- sound (SoundHost, enabled/capture: false; core.mjs:22467-22506) -- */
uint64_t un_absent_wasm_driver_sound_init(wasmModuleInstance* instance);
void un_absent_wasm_driver_sound_capture_event(
    wasmModuleInstance* instance,
    uint32_t event,
    uint32_t rate,
    uint32_t channels,
    uint32_t format
);
void un_absent_wasm_driver_sound_event(
    wasmModuleInstance* instance,
    uint32_t event,
    uint32_t rate,
    uint32_t channels,
    uint32_t format
);
uint64_t un_absent_wasm_driver_sound_read(wasmModuleInstance* instance, uint64_t buf, uint64_t bytes);
uint64_t un_absent_wasm_driver_sound_write(wasmModuleInstance* instance, uint64_t buf, uint64_t bytes);

/* ---- shm (ShmDevice, enabled: false; core.mjs:4431-4485) -------------- */
uint32_t un_absent_wasm_driver_shm_init(wasmModuleInstance* instance, uint32_t req_size);
uint32_t un_absent_wasm_driver_shm_request(wasmModuleInstance* instance, uint64_t buf, uint32_t max);
void un_absent_wasm_driver_shm_reply(wasmModuleInstance* instance, uint32_t tag, uint32_t result);
void un_absent_wasm_driver_shm_detach(wasmModuleInstance* instance, uint32_t id);
void un_absent_wasm_driver_shm_attach(
    wasmModuleInstance* instance,
    uint32_t id,
    uint32_t flags,
    uint32_t gen,
    uint64_t size,
    uint64_t pages,
    uint32_t npages
);

/* ---- net (Kernel.netImports, no proxy; core.mjs:24172-24191) ---------- */
uint64_t un_absent_wasm_driver_net_init(wasmModuleInstance* instance, uint64_t mac);
uint64_t un_absent_wasm_driver_net_rx_len(wasmModuleInstance* instance);
uint64_t un_absent_wasm_driver_net_recv(wasmModuleInstance* instance, uint64_t buf, uint64_t max);
uint64_t un_absent_wasm_driver_net_send(wasmModuleInstance* instance, uint64_t buf, uint64_t len);

/* ---- vsock (VsockDevice, enabled: false; core.mjs:3681-3726) ---------- */
uint32_t un_absent_wasm_driver_vsock_init(wasmModuleInstance* instance, uint32_t guest_cid, uint32_t rx_max);
uint32_t un_absent_wasm_driver_vsock_send(wasmModuleInstance* instance, uint64_t hdr, uint64_t data, uint32_t len);
uint32_t un_absent_wasm_driver_vsock_rx_len(wasmModuleInstance* instance);
uint32_t un_absent_wasm_driver_vsock_recv(wasmModuleInstance* instance, uint64_t buf, uint32_t max);
uint32_t un_absent_wasm_driver_vsock_keep(wasmModuleInstance* instance, uint32_t guest_port, uint32_t host_port);

/* ---- virtio (VirtioHost, no devices; core.mjs:23575-23658) ------------ */
uint32_t un_absent_wasm_driver_virtio_init(wasmModuleInstance* instance, uint32_t index);
uint64_t un_absent_wasm_driver_virtio_features(wasmModuleInstance* instance, uint32_t dev);
uint32_t un_absent_wasm_driver_virtio_set_features(wasmModuleInstance* instance, uint32_t dev, uint64_t features);
void un_absent_wasm_driver_virtio_config(
    wasmModuleInstance* instance,
    uint32_t dev,
    uint32_t offset,
    uint64_t buf,
    uint32_t len,
    uint32_t write
);
void un_absent_wasm_driver_virtio_status(wasmModuleInstance* instance, uint32_t dev, uint32_t status);
uint32_t un_absent_wasm_driver_virtio_queue_max(wasmModuleInstance* instance, uint32_t dev, uint32_t index);
uint32_t un_absent_wasm_driver_virtio_queue_set(
    wasmModuleInstance* instance,
    uint32_t dev,
    uint32_t index,
    uint32_t num,
    uint64_t desc,
    uint64_t avail,
    uint64_t used
);
uint32_t un_absent_wasm_driver_virtio_interrupt(wasmModuleInstance* instance, uint32_t dev);
void un_absent_wasm_driver_virtio_notify(wasmModuleInstance* instance, uint32_t dev, uint32_t index);

/* ---- JIT off (JitHost, enabled: false; core.mjs:20635-20726) ---------- */
uint32_t un_absent_kw_host_jit_caps(wasmModuleInstance* instance);
void un_absent_kw_host_jit_free(wasmModuleInstance* instance, uint32_t slot);
uint32_t un_absent_kw_host_jit_compile(
    wasmModuleInstance* instance,
    uint64_t ptr,
    uint64_t len,
    uint32_t slot,
    uint32_t flags
);

#endif
