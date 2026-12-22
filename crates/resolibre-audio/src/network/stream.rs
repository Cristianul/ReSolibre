//! mpv stream_cb.h. One boxed registration, a single open and one serialized cursor.

use super::{CHUNK, Source};
use crate::{PlaybackError, check_native, ffi};
use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::atomic::Ordering;

impl Source {
    /// Register the fixed private URI for this engine only.
    pub(crate) fn register(&self, handle: *mut ffi::Handle) -> Result<(), PlaybackError> {
        let data = std::ptr::from_ref(self).cast_mut().cast();
        // SAFETY: LocalPlayer owns this boxed registration through mpv_terminate_destroy.
        let result =
            unsafe { ffi::mpv_stream_cb_add_ro(handle, c"resolibre".as_ptr(), data, open) };
        check_native("register network stream", result)
    }
}

/// Refuse other URIs and reopens, including references in untrusted containers.
unsafe extern "C" fn open(
    data: *mut c_void,
    uri: *mut c_char,
    info: *mut ffi::StreamInfo,
) -> c_int {
    if data.is_null() || uri.is_null() || info.is_null() {
        return -13;
    }
    // SAFETY: mpv provides a terminated URI and our original live registration pointer.
    let (source, name) = unsafe { (&*data.cast::<Source>(), CStr::from_ptr(uri)) };
    if name != c"resolibre://stream" || source.opened.swap(true, Ordering::AcqRel) {
        return -13;
    }
    if source.initialize().is_err() {
        source.fail();
        return -13;
    }
    let callbacks = ffi::StreamInfo {
        cookie: data,
        read: Some(read),
        seek: Some(seek),
        size: Some(size),
        close: Some(close),
        cancel: Some(cancel),
    };
    // SAFETY: mpv supplies one writable callback table during open.
    unsafe { info.write(callbacks) };
    0
}

/// Copy only a completed bounded response into mpv's potentially uninitialized buffer.
unsafe extern "C" fn read(data: *mut c_void, buffer: *mut c_char, length: u64) -> i64 {
    if data.is_null() || buffer.is_null() {
        return -1;
    }
    // SAFETY: the registration outlives this callback and cancellation uses shared access.
    let source = unsafe { &*data.cast::<Source>() };
    if source.cancelled.load(Ordering::Acquire) {
        return -1;
    }
    let mut bytes = [0u8; CHUNK as usize];
    let limit = length.min(CHUNK) as usize;
    let Ok(count) = source.read_at_cursor(&mut bytes[..limit]) else {
        source.fail();
        return -1;
    };
    // SAFETY: count never exceeds length or the initialized prefix of our disjoint array.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), buffer.cast(), count as usize) };
    count
}

/// mpv serializes read and seek. Each read includes this absolute position.
unsafe extern "C" fn seek(data: *mut c_void, offset: i64) -> i64 {
    if data.is_null() || offset < 0 {
        return -1;
    }
    // SAFETY: the registration remains live until engine destruction.
    let source = unsafe { &*data.cast::<Source>() };
    if source.cancelled.load(Ordering::Acquire)
        || offset as u64 > source.size.load(Ordering::Acquire)
    {
        return -1;
    }
    source.offset.store(offset as u64, Ordering::Release);
    offset
}

/// Report the length checked at open, without additional I/O.
unsafe extern "C" fn size(data: *mut c_void) -> i64 {
    // SAFETY: the non-null cookie installed by open stays live throughout playback.
    unsafe { &*data.cast::<Source>() }
        .size
        .load(Ordering::Acquire) as i64
}

/// Wake a blocked read even when cancel arrives on another thread.
unsafe extern "C" fn cancel(data: *mut c_void) {
    // SAFETY: only shared atomic and socket operations access this live cookie.
    unsafe { &*data.cast::<Source>() }.cancel();
}

/// Close the single stream. The player retains and reaps its child after native teardown.
unsafe extern "C" fn close(data: *mut c_void) {
    // SAFETY: mpv provides the cookie installed by open exactly once at close.
    unsafe { cancel(data) };
}
