//! Host device imports.
//!
//! The first release is a *console* Linux: no display, no GPU, no audio, no
//! shared-memory windows, no vsock and no virtio devices.  Every import below
//! therefore reports "absent" using the same errno/value the JavaScript
//! runtime uses when the corresponding device is disabled — `ENODEV` for
//! `*_init`, zero feature bits, zero-length queues.  The kernel detects this
//! and logs `kwfb: no host display`, `kwinput: no host input`, ... exactly as
//! it does in JavaScript without a display.
//!
//! **These are explicit "device absent" answers, not silently successful
//! stubs.**  A guest that tries to use a device gets the documented failure
//! code, and `docs/architecture/import-compatibility.md` records each one.

use std::sync::Arc;

use wasmer::FunctionEnvMut;

use crate::host::HostState;

/// `ENODEV`: no such device.
const ENODEV: i32 = 19;

/// `wasm_driver_fb_init`: no framebuffer (`js/core/display.ts:182-186`).
pub fn fb_init() -> impl Fn() -> i64 + Send + Sync {
    move || -i64::from(ENODEV)
}

/// `wasm_driver_fb_mode`: no mode (`js/core/display.ts:187-193`).
pub fn fb_mode() -> impl Fn() -> i32 + Send + Sync {
    move || 0
}

/// `wasm_driver_fb_attach`: nothing to attach to.
pub fn fb_attach() -> impl Fn(i64, i32, i32, i32, i32) -> i32 + Send + Sync {
    move |_pixels: i64, _width: i32, _height: i32, _stride: i32, _format: i32| -ENODEV
}

/// `wasm_driver_virtio_init`: no virtio device at any index
/// (`js/core/virtio.ts:344-347`).
pub fn virtio_init() -> impl Fn(i32) -> i32 + Send + Sync {
    move |_index: i32| 0
}

/// `wasm_driver_virtio_features`: no device, no features.
pub fn virtio_features() -> impl Fn(i32) -> i64 + Send + Sync {
    move |_dev: i32| 0
}

/// `wasm_driver_virtio_set_features`: no device.
pub fn virtio_set_features() -> impl Fn(i32, i64) -> i32 + Send + Sync {
    move |_dev: i32, _features: i64| -ENODEV
}

/// `wasm_driver_virtio_config`: no configuration space to read or write.
pub fn virtio_config() -> impl Fn(i32, i32, i64, i32, i32) + Send + Sync {
    move |_dev: i32, _offset: i32, _buf: i64, _len: i32, _write: i32| {}
}

/// `wasm_driver_virtio_status`: no device status to set.
pub fn virtio_status() -> impl Fn(i32, i32) + Send + Sync {
    move |_dev: i32, _status: i32| {}
}

/// `wasm_driver_virtio_queue_max`: no queue.
pub fn virtio_queue_max() -> impl Fn(i32, i32) -> i32 + Send + Sync {
    move |_dev: i32, _queue: i32| 0
}

/// `wasm_driver_virtio_queue_set`: no queue.
pub fn virtio_queue_set() -> impl Fn(i32, i32, i32, i64, i64, i64) -> i32 + Send + Sync {
    move |_dev: i32, _queue: i32, _size: i32, _desc: i64, _avail: i64, _used: i64| -ENODEV
}

/// `wasm_driver_virtio_interrupt`: no pending interrupts.
pub fn virtio_interrupt() -> impl Fn(i32) -> i32 + Send + Sync {
    move |_dev: i32| 0
}

/// `wasm_driver_virtio_notify`: no device to notify.
pub fn virtio_notify() -> impl Fn(i32, i32) + Send + Sync {
    move |_dev: i32, _queue: i32| {}
}

/// `wasm_driver_console_size`: `(rows << 16) | cols` (`js/core/kernel.ts:776-779`).
pub fn console_size(host: Arc<HostState>) -> impl Fn() -> i32 + Send + Sync {
    move || host.console_size() as i32
}

/// `wasm_driver_block_info`: no disk (`js/core/block.ts:180-190`).
pub fn block_info() -> impl Fn(i32, i64) -> i32 + Send + Sync {
    move |_dev: i32, _info: i64| -ENODEV
}

/// `wasm_driver_block_reap`: no completed requests.
pub fn block_reap() -> impl Fn() -> i64 + Send + Sync {
    move || 0
}

/// `wasm_driver_block_submit`: no disk to submit to.
pub fn block_submit() -> impl Fn(i64) -> i32 + Send + Sync {
    move |_req: i64| -ENODEV
}

/// `wasm_driver_shm_init`: no shared-memory device (`js/core/shm.ts:268-272`).
pub fn shm_init() -> impl Fn(i32) -> i32 + Send + Sync {
    move |_req_size: i32| -ENODEV
}

/// `wasm_driver_shm_request`: no requests can be queued.
pub fn shm_request() -> impl Fn(i64, i32) -> i32 + Send + Sync {
    move |_buf: i64, _max: i32| 0
}

/// `wasm_driver_shm_reply`: nothing to reply to.
pub fn shm_reply() -> impl Fn(i32, i32) + Send + Sync {
    move |_tag: i32, _result: i32| {}
}

/// `wasm_driver_shm_detach`: nothing is attached.
pub fn shm_detach() -> impl Fn(i32) + Send + Sync {
    move |_id: i32| {}
}

/// `wasm_driver_shm_attach`: nothing is attached.
pub fn shm_attach() -> impl Fn(i32, i32, i32, i64, i64, i32) + Send + Sync {
    move |_id: i32, _flags: i32, _gen: i32, _size: i64, _pages: i64, _npages: i32| {}
}

/// `wasm_driver_net_init`: no network device.
///
/// The JavaScript host returns `-1` when no `NetDevice` was supplied
/// (`js/core/kernel.ts:706-712`); the kernel then reports that it has no
/// network rather than pretending an Ethernet link exists.
pub fn net_init() -> impl Fn(i64) -> i64 + Send + Sync {
    move |_mac: i64| -1
}

/// `wasm_driver_net_rx_len`: no frames.
pub fn net_rx_len() -> impl Fn() -> i64 + Send + Sync {
    move || 0
}

/// `wasm_driver_net_recv`: no frames.
pub fn net_recv() -> impl Fn(i64, i64) -> i64 + Send + Sync {
    move |_buf: i64, _max: i64| 0
}

/// `wasm_driver_net_send`: with no device the frame is dropped, and the
/// JavaScript host still reports the length (`js/core/kernel.ts:714-718`).
pub fn net_send() -> impl Fn(i64, i64) -> i64 + Send + Sync {
    move |_buf: i64, len: i64| len
}

/// `wasm_driver_input_init`: no input device (`js/core/input.ts:280-283`).
pub fn input_init() -> impl Fn() -> i64 + Send + Sync {
    move || -i64::from(ENODEV)
}

/// `wasm_driver_input_read`: no events.
pub fn input_read() -> impl Fn(i64, i64) -> i64 + Send + Sync {
    move |_buf: i64, _max: i64| 0
}

/// `wasm_driver_input_state`: nothing to report.
pub fn input_state() -> impl Fn(i32) + Send + Sync {
    move |_mask: i32| {}
}

/// `wasm_driver_sound_init`: no audio device (`js/core/sound.ts:203-208`).
pub fn sound_init() -> impl Fn() -> i64 + Send + Sync {
    move || -i64::from(ENODEV)
}

/// `wasm_driver_sound_event`: nothing to configure.
pub fn sound_event() -> impl Fn(i32, i32, i32, i32) + Send + Sync {
    move |_event: i32, _rate: i32, _channels: i32, _format: i32| {}
}

/// `wasm_driver_sound_write`: no device; the guest's audio is discarded.
pub fn sound_write() -> impl Fn(i64, i64) -> i64 + Send + Sync {
    move |_buf: i64, _bytes: i64| 0
}

/// `wasm_driver_vsock_init`: no AF_VSOCK transport (`js/core/vsock.ts:244-250`).
pub fn vsock_init() -> impl Fn(i32, i32) -> i32 + Send + Sync {
    move |_guest_cid: i32, _rx_max: i32| -ENODEV
}

/// `wasm_driver_vsock_send`: no transport.
pub fn vsock_send() -> impl Fn(i64, i64, i32) -> i32 + Send + Sync {
    move |_hdr: i64, _data: i64, _len: i32| -ENODEV
}

/// `wasm_driver_vsock_rx_len`: no packets.
pub fn vsock_rx_len() -> impl Fn() -> i32 + Send + Sync {
    move || 0
}

/// `wasm_driver_vsock_recv`: no packets.
pub fn vsock_recv() -> impl Fn(i64, i32) -> i32 + Send + Sync {
    move |_buf: i64, _max: i32| 0
}

/// `wasm_driver_vsock_keep`: no ports are kept open.
pub fn vsock_keep() -> impl Fn(i32, i32) -> i32 + Send + Sync {
    move |_guest_port: i32, _host_port: i32| 0
}

/// `kw_host_jit_caps`: 0 — no JIT capability is offered
/// (`js/core/jit.ts:301-308`).
pub fn jit_caps() -> impl Fn() -> i32 + Send + Sync {
    move || 0
}

/// `kw_host_jit_compile`: `-1`, since `kw_host_jit_caps` reported nothing.
pub fn jit_compile() -> impl Fn(i64, i64, i32, i32) -> i32 + Send + Sync {
    move |_ptr: i64, _len: i64, _slot: i32, _flags: i32| -1
}

/// `kw_host_jit_free`: nothing to free.
pub fn jit_free() -> impl Fn(i32) + Send + Sync {
    move |_slot: i32| {}
}

/// Write a host backtrace as a NUL-terminated string, as
/// `js/core/kernel.ts:1063-1068` does.  Rust cannot capture a portable
/// backtrace without a dependency, so the string names the runtime instead;
/// the kernel only prints it on a panic.
pub fn dump_stacktrace() -> impl Fn(FunctionEnvMut<Arc<HostState>>, i64, i64) + Send + Sync {
    move |mut env: FunctionEnvMut<Arc<HostState>>, buf: i64, max: i64| {
        let text =
            b"unkernel-wasmer: guest requested a host stack trace (not captured by this runtime)\0";
        let n = text.len().min(max.max(1) as usize);
        let host = env.data().clone();
        if let Err(e) = host.write(&mut env, buf as u64, &text[..n]) {
            tracing::debug!("wasm_dump_stacktrace: {e}");
        }
    }
}
