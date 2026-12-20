//! Task 4.4: absent/disabled device kernel imports (c/un_absent.{h,c}),
//! verified against the pinned JS host (`core.mjs`). Calls all 55 functions
//! across the 11 device groups and checks their exact JS return values.

use std::ptr;
use unkernel_native::ffi::*;

const ENODEV_U32: u32 = (-19i32) as u32;
const ENODEV_U64: u64 = (-19i64) as u64;
const ENOENT_U32: u32 = (-2i32) as u32;
const MINUS1_U32: u32 = (-1i32) as u32;
const MINUS1_U64: u64 = (-1i64) as u64;

#[test]
fn fb_usb_input_camera_absent_values() {
    let inst = ptr::null_mut();
    unsafe {
        // fb (3): DisplayHost enabled: false (core.mjs:11807-11843)
        assert_eq!(un_absent_wasm_driver_fb_init(inst), ENODEV_U64);
        assert_eq!(un_absent_wasm_driver_fb_mode(inst), (640 << 16) | 480);
        assert_eq!(un_absent_wasm_driver_fb_attach(inst, 0, 640, 480, 2560, 875713112), 0);

        // usb (7): UsbDevice ports: 0 (core.mjs:6744-6848)
        assert_eq!(un_absent_wasm_driver_usb_init(inst), ENODEV_U32);
        assert_eq!(un_absent_wasm_driver_usb_port(inst, 0), 0);
        un_absent_wasm_driver_usb_cancel(inst, 1);
        assert_eq!(un_absent_wasm_driver_usb_port_op(inst, 0, 1), ENODEV_U32);
        assert_eq!(un_absent_wasm_driver_usb_reap(inst, 0x1000, 8), 0);
        assert_eq!(un_absent_wasm_driver_usb_changed(inst), 0);
        assert_eq!(un_absent_wasm_driver_usb_submit(inst, 0x1000), ENODEV_U32);
        // Deliberate post-failed-probe behavior: out-of-range descriptor
        // pointers return -19 without touching guest memory or faulting.
        assert_eq!(un_absent_wasm_driver_usb_submit(inst, 0), ENODEV_U32);
        assert_eq!(un_absent_wasm_driver_usb_submit(inst, 1u64 << 40), ENODEV_U32);
        assert_eq!(un_absent_wasm_driver_usb_submit(inst, u64::MAX), ENODEV_U32);

        // input (3): InputHost enabled: false (core.mjs:21370-21400)
        assert_eq!(un_absent_wasm_driver_input_init(inst), ENODEV_U64);
        assert_eq!(un_absent_wasm_driver_input_read(inst, 0x1000, 16), 0);
        un_absent_wasm_driver_input_state(inst, 7);

        // camera (3): CameraHost enabled: false (core.mjs:3201-3240)
        assert_eq!(un_absent_wasm_driver_camera_init(inst), ENODEV_U64);
        assert_eq!(un_absent_wasm_driver_camera_frame(inst, 0x1000, 4096, 0, 0), 0);
        un_absent_wasm_driver_camera_stream(inst, 0, 640, 480, 1, 30, 0, 0);
    }
}

#[test]
fn bt_sound_shm_absent_values() {
    let inst = ptr::null_mut();
    unsafe {
        // bt (8): BluetoothDevice enabled: false (core.mjs:6170-6229)
        assert_eq!(un_absent_wasm_driver_bt_init(inst), ENODEV_U32);
        assert_eq!(un_absent_wasm_driver_bt_status(inst), 0);
        assert_eq!(un_absent_wasm_driver_bt_info(inst, 1), ENODEV_U32);
        assert_eq!(un_absent_wasm_driver_bt_rx_len(inst, 1), 0);
        assert_eq!(un_absent_wasm_driver_bt_recv(inst, 1, 0x1000, 64), 0);
        assert_eq!(un_absent_wasm_driver_bt_open(inst, 1), ENODEV_U32);
        un_absent_wasm_driver_bt_close(inst, 1);
        assert_eq!(un_absent_wasm_driver_bt_send(inst, 1, 0x1000, 16), ENODEV_U32);

        // sound (5): SoundHost enabled: false, captureEnabled: false (core.mjs:22467-22506)
        assert_eq!(un_absent_wasm_driver_sound_init(inst), ENODEV_U64);
        un_absent_wasm_driver_sound_capture_event(inst, 1, 48000, 2, 0);
        un_absent_wasm_driver_sound_event(inst, 1, 48000, 2, 0);
        assert_eq!(un_absent_wasm_driver_sound_read(inst, 0x1000, 256), 0);
        assert_eq!(un_absent_wasm_driver_sound_write(inst, 0x1000, 256), 0);

        // shm (5): ShmDevice enabled: false (core.mjs:4431-4485)
        assert_eq!(un_absent_wasm_driver_shm_init(inst, 64), ENODEV_U32);
        assert_eq!(un_absent_wasm_driver_shm_request(inst, 0x1000, 64), 0);
        un_absent_wasm_driver_shm_reply(inst, 1, 0);
        un_absent_wasm_driver_shm_detach(inst, 1);
        un_absent_wasm_driver_shm_attach(inst, 1, 0, 1, 4096, 0x2000, 1);
    }
}

#[test]
fn net_vsock_virtio_jit_off_absent_values() {
    let inst = ptr::null_mut();
    unsafe {
        // net (4): Kernel.netImports, no proxy (core.mjs:24172-24191)
        assert_eq!(un_absent_wasm_driver_net_init(inst, 0x1000), MINUS1_U64);
        assert_eq!(un_absent_wasm_driver_net_rx_len(inst), 0);
        assert_eq!(un_absent_wasm_driver_net_recv(inst, 0x1000, 1500), 0);
        assert_eq!(un_absent_wasm_driver_net_send(inst, 0x1000, 64), 64);

        // vsock (5): VsockDevice enabled: false, until task 4.3 (core.mjs:3681-3726)
        assert_eq!(un_absent_wasm_driver_vsock_init(inst, 3, 65536), ENODEV_U32);
        assert_eq!(un_absent_wasm_driver_vsock_send(inst, 0x1000, 0x2000, 32), 0);
        assert_eq!(un_absent_wasm_driver_vsock_rx_len(inst), 0);
        assert_eq!(un_absent_wasm_driver_vsock_recv(inst, 0x1000, 64), 0);
        assert_eq!(un_absent_wasm_driver_vsock_keep(inst, 1000, 2000), 0);

        // virtio (9): VirtioHost, no devices (core.mjs:23575-23658)
        assert_eq!(un_absent_wasm_driver_virtio_init(inst, 0), 0);
        assert_eq!(un_absent_wasm_driver_virtio_features(inst, 0), 0);
        assert_eq!(un_absent_wasm_driver_virtio_set_features(inst, 0, 1), ENODEV_U32);
        un_absent_wasm_driver_virtio_config(inst, 0, 0, 0x1000, 8, 0);
        un_absent_wasm_driver_virtio_status(inst, 0, 1);
        assert_eq!(un_absent_wasm_driver_virtio_queue_max(inst, 0, 0), 0);
        assert_eq!(un_absent_wasm_driver_virtio_queue_set(inst, 0, 0, 16, 0, 0, 0), ENOENT_U32);
        assert_eq!(un_absent_wasm_driver_virtio_interrupt(inst, 0), 0);
        un_absent_wasm_driver_virtio_notify(inst, 0, 0);

        // JIT off (3): JitHost enabled: false (core.mjs:20635-20726)
        assert_eq!(un_absent_kw_host_jit_caps(inst), 0);
        un_absent_kw_host_jit_free(inst, 0);
        assert_eq!(un_absent_kw_host_jit_compile(inst, 0x1000, 128, 0, 0), MINUS1_U32);
    }
}
