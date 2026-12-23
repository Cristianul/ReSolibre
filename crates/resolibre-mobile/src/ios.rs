//! Controller-only iOS adapter. No audio, file paths or keys cross the React bridge.
use crate::devices;
use resolibre_link::{PairingStore, State};
use std::ffi::{CStr, CString, c_char};

const UNAVAILABLE: &str = "Device store unavailable";
struct Keychain {
    read: unsafe extern "C" fn(*mut u8, usize) -> isize,
    write: unsafe extern "C" fn(*const u8, usize) -> bool,
}

impl PairingStore for Keychain {
    /// Distinguish an empty Keychain item from failed access or malformed data.
    fn read(&self) -> Result<Option<String>, &'static str> {
        let mut bytes = [0; 512];
        // SAFETY: the application callback writes synchronously within this live buffer.
        let count = unsafe { (self.read)(bytes.as_mut_ptr(), bytes.len()) };
        if count == 0 {
            return Ok(None);
        }
        let count = usize::try_from(count).map_err(|_| UNAVAILABLE)?;
        let value = bytes.get(..count).ok_or(UNAVAILABLE)?;
        Ok(Some(
            std::str::from_utf8(value)
                .map_err(|_| UNAVAILABLE)?
                .to_owned(),
        ))
    }

    /// Keep the opaque credential on the native vault worker.
    fn write(&self, value: &str) -> Result<(), &'static str> {
        // SAFETY: the callback copies the bounded bytes before returning.
        if unsafe { (self.write)(value.as_ptr(), value.len()) } {
            Ok(())
        } else {
            Err(UNAVAILABLE)
        }
    }
}

/// Initialize one native endpoint for the app lifetime.
/// # Safety
/// Both callbacks must remain valid on the vault worker for the process lifetime.
/// The reader respects capacity. Neither callback may retain its byte pointer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn resolibre_start(
    read: unsafe extern "C" fn(*mut u8, usize) -> isize,
    write: unsafe extern "C" fn(*const u8, usize) -> bool,
) -> bool {
    devices::start("ReSolibre iPhone", Keychain { read, write })
}

/// Restrict the controller to a blank local catalog and the common typed remote commands.
fn controller(op: &str, value: &str) -> Option<String> {
    if value.len() > 4096 {
        return None;
    }
    match op {
        "tick" => devices::exchange("tick", &serde_json::to_string(&State::default()).ok()?),
        "view" | "selectDevice" | "rows" | "send" | "join" | "discover" | "disable"
        | "addDevice" | "confirm" | "stop" | "forget" | "forgetAll" | "close" => {
            devices::exchange(op, value)
        }
        _ => None,
    }
}

/// Return owned UTF-8 JSON, or null on invalid input. Release via resolibre_free.
/// # Safety
/// Both inputs must be valid null-terminated strings for this synchronous call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn resolibre_exchange(
    op: *const c_char,
    value: *const c_char,
) -> *mut c_char {
    if op.is_null() || value.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: both borrowed C strings are live until this function returns.
    let (op, value) = unsafe { (CStr::from_ptr(op), CStr::from_ptr(value)) };
    let result = op
        .to_str()
        .ok()
        .and_then(|op| controller(op, value.to_str().ok()?));
    result
        .and_then(|s| CString::new(s).ok())
        .map_or(std::ptr::null_mut(), CString::into_raw)
}

/// Release one response allocated by resolibre_exchange.
/// # Safety
/// Pointer must be null or a still-owned response, unmodified and released exactly once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn resolibre_free(pointer: *mut c_char) {
    if !pointer.is_null() {
        // SAFETY: this takes back the unique pointer produced by CString::into_raw.
        drop(unsafe { CString::from_raw(pointer) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use resolibre_link::{Action, Endpoint};
    use serde_json::{Value, json};
    use std::time::{Duration, Instant};

    /// Simulate a Keychain that is unavailable before the first unlock.
    unsafe extern "C" fn locked(_: *mut u8, _: usize) -> isize {
        -1
    }

    /// Reject a callback claiming a length outside its output buffer.
    unsafe extern "C" fn oversized(_: *mut u8, _: usize) -> isize {
        513
    }

    /// Supply an empty, fresh installation to the namespace fixture.
    unsafe extern "C" fn missing(_: *mut u8, _: usize) -> isize {
        0
    }

    /// Model a successful write without retaining the ephemeral credential.
    unsafe extern "C" fn accept(_: *const u8, count: usize) -> bool {
        (1..=512).contains(&count)
    }

    /// Corrupt callbacks, invalid bridge arguments and unsupported commands fail closed.
    #[test]
    fn rejects_invalid_inputs() {
        for read in [
            locked as unsafe extern "C" fn(*mut u8, usize) -> isize,
            oversized,
        ] {
            let store = Keychain {
                read,
                write: accept,
            };
            assert!(store.read().is_err());
        }
        // SAFETY: null inputs are explicitly rejected before the adapter dereferences them.
        assert!(unsafe { resolibre_exchange(std::ptr::null(), c"".as_ptr()) }.is_null());
        assert!(controller("art", "").is_none());
        assert!(controller("control", "").is_none());
        assert!(controller("send", &"x".repeat(4097)).is_none());
    }

    /// Cross both ownership boundaries using the same strings as the Objective-C controller.
    fn call(op: &str, value: &str) -> Value {
        let op = CString::new(op).unwrap();
        let data = CString::new(value).unwrap();
        // SAFETY: the inputs stay alive for the call and we release the returned buffer once.
        unsafe {
            let reply = resolibre_exchange(op.as_ptr(), data.as_ptr());
            assert!(!reply.is_null());
            let result = serde_json::from_slice(CStr::from_ptr(reply).to_bytes()).unwrap();
            resolibre_free(reply);
            result
        }
    }

    /// The host test must run inside a fresh network namespace, never against a user's desktop.
    #[test]
    #[ignore = "requires isolated loopback from tools/check_device_discovery.sh"]
    fn controller_round_trip() {
        assert_eq!(std::env::var("RESOLIBRE_TEST_ROLE").as_deref(), Ok("ios"));
        let pc = Endpoint::new(false, "Synthetic");
        // SAFETY: fixture functions are static, bounded and do not retain their inputs.
        assert!(unsafe { resolibre_start(missing, accept) });
        let until = Instant::now() + Duration::from_secs(8);
        while !pc.view().0.starts_with("Waiting at") || call("tick", "")["storage"] != "" {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(20));
        }
        call("addDevice", "127.0.0.1");
        call("join", "127.0.0.1");
        let state = State {
            title: "Fixture".into(),
            revision: 17,
            duration: 90,
            ..State::default()
        };
        let session = loop {
            let view = call("tick", "");
            pc.link.update(state.clone());
            assert!(Instant::now() < until);
            let status = pc.view().0;
            if status.starts_with("Compare ") && view["status"] == status {
                pc.link.confirm(&status);
                call("confirm", &status);
            }
            if view["peer"]["title"] == "Fixture" {
                break view["session"].as_u64().unwrap();
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let request = json!([session,17,{"seek":42}]).to_string();
        assert!(!call("send", &request)["error"].is_null());
        call("selectDevice", &json!([session, true]).to_string());
        assert!(!call("send", &json!([session, 16, "next"]).to_string())["error"].is_null());
        assert!(!call("send", &json!([session + 1, 17, "next"]).to_string())["error"].is_null());
        assert!(call("send", &request)["error"].is_null());
        while !matches!(pc.link.update(state.clone()), Some(Action::Seek(42))) {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(20));
        }
        call("stop", "");
        assert!(!call("send", &request)["error"].is_null());
        assert!(call("view", "")["peer"].is_null());
        call("close", "");
    }
}
