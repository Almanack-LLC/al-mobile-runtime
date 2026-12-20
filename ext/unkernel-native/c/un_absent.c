/* Absent/disabled device kernel imports (design D8, task 4.4); see un_absent.h.
 *
 * Matches the pinned JS host's (`core.mjs`) absent-device probe contract.
 * Post-failed-probe calls that in JS touch guest memory (`usb_submit`,
 * `shm_attach`, `fb_attach`) intentionally return their disabled error or
 * no-op without reading guest memory (deliberate exception to throwing on
 * unexpected post-probe calls). */
#include "un_absent.h"

#define UN_ENODEV_U32 ((uint32_t)(int32_t)-19)
#define UN_ENODEV_U64 ((uint64_t)(int64_t)-19)
#define UN_ENOENT_U32 ((uint32_t)(int32_t)-2)
#define UN_MINUS1_U32 ((uint32_t)(int32_t)-1)
#define UN_MINUS1_U64 ((uint64_t)(int64_t)-1)

/* ---- fb (DisplayHost, enabled: false) --------------------------------- */

uint64_t un_absent_wasm_driver_fb_init(wasmModuleInstance* instance) {
    (void)instance;
    /* core.mjs:11809: return this.enabled ? 0n : -BigInt(ENODEV$2) (19) */
    return UN_ENODEV_U64;
}

uint32_t un_absent_wasm_driver_fb_mode(wasmModuleInstance* instance) {
    (void)instance;
    /* core.mjs:11746-11749,11811-11816: DEFAULT_DISPLAY_SIZE { width: 640, height: 480 } */
    return (640u << 16) | 480u;
}

uint32_t un_absent_wasm_driver_fb_attach(
    wasmModuleInstance* instance,
    uint64_t pixels,
    uint32_t width,
    uint32_t height,
    uint32_t stride,
    uint32_t format
) {
    (void)instance;
    (void)pixels;
    (void)width;
    (void)height;
    (void)stride;
    (void)format;
    /* Deliberate post-failed-probe exception: JS (core.mjs:11818-11842) would
     * attach and return #physical(mode) for a valid pixels address even when
     * disabled, but fb_init returned -19 so the kernel never attaches. Return 0. */
    return 0u;
}

/* ---- usb (UsbDevice, ports: 0, enabled: false) ------------------------ */

uint32_t un_absent_wasm_driver_usb_init(wasmModuleInstance* instance) {
    (void)instance;
    /* core.mjs:6746: if (!this.enabled) return -19 */
    return UN_ENODEV_U32;
}

uint32_t un_absent_wasm_driver_usb_port(wasmModuleInstance* instance, uint32_t slot) {
    (void)instance;
    (void)slot;
    /* core.mjs:6757: if (!s || slot >>> 0 >= this.ports) return 0 */
    return 0u;
}

void un_absent_wasm_driver_usb_cancel(wasmModuleInstance* instance, uint32_t id) {
    (void)instance;
    (void)id;
    /* core.mjs:6841: if (!this.#xfers.delete(id)) return */
}

uint32_t un_absent_wasm_driver_usb_port_op(wasmModuleInstance* instance, uint32_t slot, uint32_t op) {
    (void)instance;
    (void)slot;
    (void)op;
    /* core.mjs:6764: if (!s || slot >>> 0 >= this.ports || !s.connected) return -19 */
    return UN_ENODEV_U32;
}

uint32_t un_absent_wasm_driver_usb_reap(wasmModuleInstance* instance, uint64_t ptr, uint32_t max) {
    (void)instance;
    (void)ptr;
    (void)max;
    /* core.mjs:6848: if (!this.#done.length) return 0 */
    return 0u;
}

uint32_t un_absent_wasm_driver_usb_changed(wasmModuleInstance* instance) {
    (void)instance;
    /* core.mjs:6750-6753: returns #changed (0) */
    return 0u;
}

uint32_t un_absent_wasm_driver_usb_submit(wasmModuleInstance* instance, uint64_t ptr) {
    (void)instance;
    (void)ptr;
    /* Deliberate post-failed-probe exception: JS (core.mjs:6767-6773) builds
     * a DataView on `ptr` (and can throw on an out-of-range pointer) before
     * returning -19 when ports == 0. Native rejects early with -19 without
     * reading guest memory. */
    return UN_ENODEV_U32;
}

/* ---- input (InputHost, enabled: false) -------------------------------- */

uint64_t un_absent_wasm_driver_input_init(wasmModuleInstance* instance) {
    (void)instance;
    /* core.mjs:21372: return this.enabled ? 0n : -BigInt(ENODEV$1) (19) */
    return UN_ENODEV_U64;
}

uint64_t un_absent_wasm_driver_input_read(wasmModuleInstance* instance, uint64_t buf, uint64_t max) {
    (void)instance;
    (void)buf;
    (void)max;
    /* core.mjs:21376: queue empty -> return 0n */
    return 0u;
}

void un_absent_wasm_driver_input_state(wasmModuleInstance* instance, uint32_t mask) {
    (void)instance;
    (void)mask;
    /* core.mjs:21390-21400: no active keys/buttons/onChange -> no-op */
}

/* ---- camera (CameraHost, enabled: false) ------------------------------ */

uint64_t un_absent_wasm_driver_camera_init(wasmModuleInstance* instance) {
    (void)instance;
    /* core.mjs:3203: if (!this.enabled) return -BigInt(ENODEV$3) (19) */
    return UN_ENODEV_U64;
}

uint64_t un_absent_wasm_driver_camera_frame(
    wasmModuleInstance* instance,
    uint64_t buf,
    uint64_t bytes,
    uint64_t idp,
    uint64_t chunkp
) {
    (void)instance;
    (void)buf;
    (void)bytes;
    (void)idp;
    (void)chunkp;
    /* core.mjs:3237-3239: !this.format -> return 0n */
    return 0u;
}

void un_absent_wasm_driver_camera_stream(
    wasmModuleInstance* instance,
    uint32_t fourcc,
    uint32_t width,
    uint32_t height,
    uint32_t num,
    uint32_t den,
    uint32_t bitrate,
    uint32_t gop
) {
    (void)instance;
    (void)fourcc;
    (void)width;
    (void)height;
    (void)num;
    (void)den;
    (void)bitrate;
    (void)gop;
    /* core.mjs:3207-3232: disabled camera stream -> no-op */
}

/* ---- bt (BluetoothDevice, enabled: false, #id: 0) --------------------- */

uint32_t un_absent_wasm_driver_bt_init(wasmModuleInstance* instance) {
    (void)instance;
    /* core.mjs:6172: if (!this.enabled) return -19 */
    return UN_ENODEV_U32;
}

uint32_t un_absent_wasm_driver_bt_status(wasmModuleInstance* instance) {
    (void)instance;
    /* core.mjs:6176-6179: (#id == 0, #events == 0) -> 0 */
    return 0u;
}

uint32_t un_absent_wasm_driver_bt_info(wasmModuleInstance* instance, uint32_t id) {
    (void)instance;
    (void)id;
    /* core.mjs:6181: current(id) is false -> -19 */
    return UN_ENODEV_U32;
}

uint32_t un_absent_wasm_driver_bt_rx_len(wasmModuleInstance* instance, uint32_t id) {
    (void)instance;
    (void)id;
    /* core.mjs:6216: current(id) is false -> 0 */
    return 0u;
}

uint32_t un_absent_wasm_driver_bt_recv(wasmModuleInstance* instance, uint32_t id, uint64_t buf, uint32_t max) {
    (void)instance;
    (void)id;
    (void)buf;
    (void)max;
    /* core.mjs:6218: if (!current(id) || !this.#rx.length) return 0 */
    return 0u;
}

uint32_t un_absent_wasm_driver_bt_open(wasmModuleInstance* instance, uint32_t id) {
    (void)instance;
    (void)id;
    /* core.mjs:6183: if (!current(id)) return -19 */
    return UN_ENODEV_U32;
}

void un_absent_wasm_driver_bt_close(wasmModuleInstance* instance, uint32_t id) {
    (void)instance;
    (void)id;
    /* core.mjs:6191: if (!current(id)) return */
}

uint32_t un_absent_wasm_driver_bt_send(wasmModuleInstance* instance, uint32_t id, uint64_t buf, uint32_t len) {
    (void)instance;
    (void)id;
    (void)buf;
    (void)len;
    /* core.mjs:6198: if (!current(id)) return -19 */
    return UN_ENODEV_U32;
}

/* ---- sound (SoundHost, enabled: false, captureEnabled: false) --------- */

uint64_t un_absent_wasm_driver_sound_init(wasmModuleInstance* instance) {
    (void)instance;
    /* core.mjs:22469: if (!this.enabled && !this.captureEnabled) return -BigInt(ENODEV) (19) */
    return UN_ENODEV_U64;
}

void un_absent_wasm_driver_sound_capture_event(
    wasmModuleInstance* instance,
    uint32_t event,
    uint32_t rate,
    uint32_t channels,
    uint32_t format
) {
    (void)instance;
    (void)event;
    (void)rate;
    (void)channels;
    (void)format;
    /* core.mjs:22477-22480: disabled sound capture event -> no-op */
}

void un_absent_wasm_driver_sound_event(
    wasmModuleInstance* instance,
    uint32_t event,
    uint32_t rate,
    uint32_t channels,
    uint32_t format
) {
    (void)instance;
    (void)event;
    (void)rate;
    (void)channels;
    (void)format;
    /* core.mjs:22473-22476: disabled sound event -> no-op */
}

uint64_t un_absent_wasm_driver_sound_read(wasmModuleInstance* instance, uint64_t buf, uint64_t bytes) {
    (void)instance;
    (void)buf;
    (void)bytes;
    /* core.mjs:22484: if (!f || n <= 0 || !this.captureState.playing) return 0n */
    return 0u;
}

uint64_t un_absent_wasm_driver_sound_write(wasmModuleInstance* instance, uint64_t buf, uint64_t bytes) {
    (void)instance;
    (void)buf;
    (void)bytes;
    /* core.mjs:22506: if (!f || n <= 0) return 0n */
    return 0u;
}

/* ---- shm (ShmDevice, enabled: false) ---------------------------------- */

uint32_t un_absent_wasm_driver_shm_init(wasmModuleInstance* instance, uint32_t req_size) {
    (void)instance;
    (void)req_size;
    /* core.mjs:4433: if (!this.enabled) return -19 */
    return UN_ENODEV_U32;
}

uint32_t un_absent_wasm_driver_shm_request(wasmModuleInstance* instance, uint64_t buf, uint32_t max) {
    (void)instance;
    (void)buf;
    (void)max;
    /* core.mjs:4439: queue empty -> return 0 */
    return 0u;
}

void un_absent_wasm_driver_shm_reply(wasmModuleInstance* instance, uint32_t tag, uint32_t result) {
    (void)instance;
    (void)tag;
    (void)result;
    /* core.mjs:4478: if (!p) return */
}

void un_absent_wasm_driver_shm_detach(wasmModuleInstance* instance, uint32_t id) {
    (void)instance;
    (void)id;
    /* core.mjs:4467: if (!this.#recs.has(id >>> 0)) return */
}

void un_absent_wasm_driver_shm_attach(
    wasmModuleInstance* instance,
    uint32_t id,
    uint32_t flags,
    uint32_t gen,
    uint64_t size,
    uint64_t pages,
    uint32_t npages
) {
    (void)instance;
    (void)id;
    (void)flags;
    (void)gen;
    (void)size;
    (void)pages;
    (void)npages;
    /* Deliberate post-failed-probe exception: JS (core.mjs:4444-4465) reads
     * the page list and registers the attachment even when shm_init would
     * return -19. Native treats this as a no-op without reading guest memory. */
}

/* ---- net (Kernel.netImports, opts.net unset) -------------------------- */

uint64_t un_absent_wasm_driver_net_init(wasmModuleInstance* instance, uint64_t mac) {
    (void)instance;
    (void)mac;
    /* core.mjs:24174: if (!net) return -1n */
    return UN_MINUS1_U64;
}

uint64_t un_absent_wasm_driver_net_rx_len(wasmModuleInstance* instance) {
    (void)instance;
    /* core.mjs:24185: netRx empty -> 0n */
    return 0u;
}

uint64_t un_absent_wasm_driver_net_recv(wasmModuleInstance* instance, uint64_t buf, uint64_t max) {
    (void)instance;
    (void)buf;
    (void)max;
    /* core.mjs:24188: if (!f) return 0n */
    return 0u;
}

uint64_t un_absent_wasm_driver_net_send(wasmModuleInstance* instance, uint64_t buf, uint64_t len) {
    (void)instance;
    (void)buf;
    /* core.mjs:24182-24183: k.opts.net?.send(...); return len */
    return len;
}

/* ---- vsock (VsockDevice, enabled: false; until task 4.3) -------------- */

uint32_t un_absent_wasm_driver_vsock_init(wasmModuleInstance* instance, uint32_t guest_cid, uint32_t rx_max) {
    (void)instance;
    (void)guest_cid;
    (void)rx_max;
    /* core.mjs:3683: if (!this.enabled) return -19 */
    return UN_ENODEV_U32;
}

uint32_t un_absent_wasm_driver_vsock_send(wasmModuleInstance* instance, uint64_t hdr, uint64_t data, uint32_t len) {
    (void)instance;
    (void)hdr;
    (void)data;
    (void)len;
    /* core.mjs:3707-3708: this.onPacket?.(pkt); return 0 */
    return 0u;
}

uint32_t un_absent_wasm_driver_vsock_rx_len(wasmModuleInstance* instance) {
    (void)instance;
    /* core.mjs:3711: queue empty -> 0 */
    return 0u;
}

uint32_t un_absent_wasm_driver_vsock_recv(wasmModuleInstance* instance, uint64_t buf, uint32_t max) {
    (void)instance;
    (void)buf;
    (void)max;
    /* core.mjs:3713: if (this.#head >= this.#queue.length) return 0 */
    return 0u;
}

uint32_t un_absent_wasm_driver_vsock_keep(wasmModuleInstance* instance, uint32_t guest_port, uint32_t host_port) {
    (void)instance;
    (void)guest_port;
    (void)host_port;
    /* core.mjs:3710: this.keep unset -> 0 */
    return 0u;
}

/* ---- virtio (VirtioHost, #devices empty) ------------------------------ */

uint32_t un_absent_wasm_driver_virtio_init(wasmModuleInstance* instance, uint32_t index) {
    (void)instance;
    (void)index;
    /* core.mjs:23577: this.#devices[index >>> 0]?.model.deviceId ?? 0 */
    return 0u;
}

uint64_t un_absent_wasm_driver_virtio_features(wasmModuleInstance* instance, uint32_t dev) {
    (void)instance;
    (void)dev;
    /* core.mjs:23581: !d -> 0n */
    return 0u;
}

uint32_t un_absent_wasm_driver_virtio_set_features(wasmModuleInstance* instance, uint32_t dev, uint64_t features) {
    (void)instance;
    (void)dev;
    (void)features;
    /* core.mjs:23585: if (!d) return -19 */
    return UN_ENODEV_U32;
}

void un_absent_wasm_driver_virtio_config(
    wasmModuleInstance* instance,
    uint32_t dev,
    uint32_t offset,
    uint64_t buf,
    uint32_t len,
    uint32_t write
) {
    (void)instance;
    (void)dev;
    (void)offset;
    (void)buf;
    (void)len;
    (void)write;
    /* core.mjs:23597: if (!d) return */
}

void un_absent_wasm_driver_virtio_status(wasmModuleInstance* instance, uint32_t dev, uint32_t status) {
    (void)instance;
    (void)dev;
    (void)status;
    /* core.mjs:23609: if (!d) return */
}

uint32_t un_absent_wasm_driver_virtio_queue_max(wasmModuleInstance* instance, uint32_t dev, uint32_t index) {
    (void)instance;
    (void)dev;
    (void)index;
    /* core.mjs:23619: this.#slot(dev)?.model.queueSizes[index >>> 0] ?? 0 */
    return 0u;
}

uint32_t un_absent_wasm_driver_virtio_queue_set(
    wasmModuleInstance* instance,
    uint32_t dev,
    uint32_t index,
    uint32_t num,
    uint64_t desc,
    uint64_t avail,
    uint64_t used
) {
    (void)instance;
    (void)dev;
    (void)index;
    (void)num;
    (void)desc;
    (void)avail;
    (void)used;
    /* core.mjs:23623: if (!d || i >= d.model.queueSizes.length) return -2 */
    return UN_ENOENT_U32;
}

uint32_t un_absent_wasm_driver_virtio_interrupt(wasmModuleInstance* instance, uint32_t dev) {
    (void)instance;
    (void)dev;
    /* core.mjs:23654: if (!d) return 0 */
    return 0u;
}

void un_absent_wasm_driver_virtio_notify(wasmModuleInstance* instance, uint32_t dev, uint32_t index) {
    (void)instance;
    (void)dev;
    (void)index;
    /* core.mjs:23645: if (!d || !q) return */
}

/* ---- JIT off (JitHost, enabled: false) -------------------------------- */

uint32_t un_absent_kw_host_jit_caps(wasmModuleInstance* instance) {
    (void)instance;
    /* core.mjs:20643: if (!this.stats.enabled) return 0 */
    return 0u;
}

void un_absent_kw_host_jit_free(wasmModuleInstance* instance, uint32_t slot) {
    (void)instance;
    (void)slot;
    /* core.mjs:20713-20726: catches "free of slot ...", logs warning, returns void */
}

uint32_t un_absent_kw_host_jit_compile(
    wasmModuleInstance* instance,
    uint64_t ptr,
    uint64_t len,
    uint32_t slot,
    uint32_t flags
) {
    (void)instance;
    (void)ptr;
    (void)len;
    (void)slot;
    (void)flags;
    /* core.mjs:20667,20694: catches "JIT not enabled", returns -1 */
    return UN_MINUS1_U32;
}
