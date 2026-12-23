//! Small JNI boundary. One playback service owns the link. Audio never locks the service.
use super::devices;
use super::pcm::Filter;
use jni::{
    JNIEnv,
    objects::{JByteBuffer, JDoubleArray, JObject, JString},
    sys::jstring,
};
use resolibre_core::equalizer::Equalizer;
use serde_json::json;
use std::cell::RefCell;

thread_local! {static FILTER:RefCell<Filter>=RefCell::new(Filter::default());}

struct AndroidStore {
    vm: jni::JavaVM,
    vault: jni::objects::GlobalRef,
}
const UNAVAILABLE: &str = "Device store unavailable";

impl resolibre_link::PairingStore for AndroidStore {
    /// Attach the native worker only for the duration of a vault read.
    fn read(&self) -> Result<Option<String>, &'static str> {
        let mut env = self.vm.attach_current_thread().map_err(|_| UNAVAILABLE)?;
        let value = env
            .call_method(&self.vault, "readDevices", "()Ljava/lang/String;", &[])
            .and_then(|v| v.l())
            .map_err(|_| UNAVAILABLE)?;
        if value.is_null() {
            return Err(UNAVAILABLE);
        }
        let text: String = env
            .get_string(&JString::from(value))
            .map_err(|_| UNAVAILABLE)?
            .into();
        Ok((!text.is_empty()).then_some(text))
    }

    /// Keep the credential off the React bridge and propagate a failed durable commit.
    fn write(&self, value: &str) -> Result<(), &'static str> {
        let mut env = self.vm.attach_current_thread().map_err(|_| UNAVAILABLE)?;
        let data = env.new_string(value).map_err(|_| UNAVAILABLE)?;
        let saved = env
            .call_method(
                &self.vault,
                "writeDevices",
                "(Ljava/lang/String;)Z",
                &[(&data).into()],
            )
            .and_then(|v| v.z())
            .map_err(|_| UNAVAILABLE)?;
        saved.then_some(()).ok_or(UNAVAILABLE)
    }
}

/// Retain the application-scoped vault adapter, never a service or activity.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_resolibre_Native_initDevices(
    mut env: JNIEnv,
    _: JObject,
    name: JString,
    vault: JObject,
) -> bool {
    let (Ok(vm), Ok(vault), Ok(name)) = (
        env.get_java_vm(),
        env.new_global_ref(vault),
        env.get_string(&name),
    ) else {
        return false;
    };
    let label: String = name.into();
    devices::start(&label, AndroidStore { vm, vault })
}

/// Convert bounded control JSON to owned JVM text. Null signals invalid input.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_resolibre_Native_exchange(
    mut env: JNIEnv,
    _: JObject,
    op: JString,
    value: JString,
) -> jstring {
    let response = (|| {
        let cmd: String = env.get_string(&op).ok()?.into();
        let data: String = env.get_string(&value).ok()?.into();
        let limit = if cmd == "art" {
            resolibre_link::RGB / 3 * 4
        } else {
            65000
        };
        if data.len() > limit {
            return None;
        }
        Some(
            env.new_string(devices::exchange(&cmd, &data)?)
                .ok()?
                .into_raw(),
        )
    })();
    response.unwrap_or(std::ptr::null_mut())
}

/// The caller exclusively owns a direct native-order output buffer until this call returns.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_resolibre_Native_render(
    env: JNIEnv,
    _: JObject,
    buf: JByteBuffer,
    bytes: i32,
    rate: i32,
    channels: i32,
    params: JDoubleArray,
    flush: bool,
) {
    let Ok(data) = env.get_direct_buffer_address(&buf) else {
        return;
    };
    if bytes <= 0
        || bytes % 2 != 0
        || bytes as usize > env.get_direct_buffer_capacity(&buf).unwrap_or(0)
        || !(data as usize).is_multiple_of(2)
    {
        return;
    }
    let mut values = [0.0; 12];
    if env
        .get_double_array_region(&params, 0, &mut values)
        .is_err()
    {
        return;
    }
    let mut bands = [0.0; 10];
    bands.copy_from_slice(&values[..10]);
    let Ok(eq) = Equalizer::new(values[11] != 0.0, bands, values[10]) else {
        return;
    };
    // SAFETY: direct storage is aligned, exclusively borrowed and bounded by JVM capacity above.
    let samples = unsafe { std::slice::from_raw_parts_mut(data.cast::<i16>(), bytes as usize / 2) };
    FILTER.with(|f| {
        f.borrow_mut()
            .render(samples, rate as u32, channels as usize, eq, flush)
    });
}

use std::sync::atomic::{AtomicI64, Ordering};
static JOB: AtomicI64 = AtomicI64::new(0);

/// Invalidate obsolete work when the service releases its queue.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_resolibre_Native_cancel(_: JNIEnv, _: JObject, version: i64) {
    JOB.store(version, Ordering::Release);
}

/// Duplicate a Java-owned read-only descriptor, never retaining it after the worker returns.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_resolibre_Native_measure(
    env: JNIEnv,
    _: JObject,
    fd: i32,
    version: i64,
) -> jstring {
    use std::os::fd::BorrowedFd;
    let result = std::panic::catch_unwind(|| {
        if fd < 0 {
            return None;
        }
        // SAFETY: Kotlin keeps ParcelFileDescriptor open across this synchronous JNI call.
        let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
        let copy = borrowed.try_clone_to_owned().ok()?;
        super::analysis::measure(copy.into(), || JOB.load(Ordering::Acquire) != version)
    })
    .ok()
    .flatten();
    env.new_string(json!(result).to_string())
        .map(|s| s.into_raw())
        .unwrap_or_default()
}

/// Reuse the portable fallback overlap policy when phase evidence is unavailable.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_resolibre_Native_overlap(
    _: JNIEnv,
    _: JObject,
    current: i64,
    next: i64,
) -> i64 {
    use resolibre_core::{playback_edges::PlaybackRegion, transition::TransitionPlan};
    let region = |ms: i64| PlaybackRegion {
        start: 0.0,
        end: ms as f64 / 1000.0,
    };
    TransitionPlan::prepare(region(current), region(next), None, None)
        .map(|plan| ((plan.outgoing_end - plan.outgoing_start) * 1000.0).round() as i64)
        .unwrap_or(0)
}

/// Format only source facts for the phone UI. The service supplies at most 42 header bytes.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_resolibre_Native_describe(
    mut env: JNIEnv,
    _: JObject,
    mime: JString,
    rate: i32,
    channels: i32,
    header: jni::objects::JByteArray,
) -> jstring {
    use resolibre_core::track_info::CompressionKind;
    let Ok(name) = env.get_string(&mime) else {
        return std::ptr::null_mut();
    };
    let Ok(bytes) = env.convert_byte_array(header) else {
        return std::ptr::null_mut();
    };
    let info = super::stream::describe(&name.to_string_lossy(), rate, channels, &bytes);
    let view = json!({
        "codec": info.codec.label(),
        "lossless": info.codec.compression() == CompressionKind::Lossless,
        "rate": info.sample_rate_hz,
        "channels": info.channels,
        "depth": info.bits_per_sample,
    });
    env.new_string(view.to_string())
        .map(|s| s.into_raw())
        .unwrap_or_default()
}
