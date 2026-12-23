//! One native playback destination for the app, system controls and LAN snapshots.
use resolibre_link::{Action, Endpoint, State};
use serde_json::json;
use std::sync::{Arc, LazyLock, Mutex};

struct MobileLink {
    endpoint: Endpoint,
    selected: Option<u64>,
    local_cover: Option<Arc<str>>,
    peer_cover: Option<Arc<str>>,
}

static LINK: LazyLock<Mutex<Option<MobileLink>>> = LazyLock::new(|| Mutex::new(None));

/// Bind an installation vault to the lifetime of the native service.
pub(crate) fn start(label: &str, store: impl resolibre_link::PairingStore) -> bool {
    let Ok(mut slot) = LINK.lock() else {
        return false;
    };
    *slot = Some(MobileLink {
        endpoint: Endpoint::remembered(true, label, store),
        selected: None,
        local_cover: None,
        peer_cover: None,
    });
    true
}

/// Process trusted service commands separately from untrusted wire messages.
pub(crate) fn exchange(op: &str, value: &str) -> Option<String> {
    let mut slot = LINK.lock().ok()?;
    if op == "close" {
        *slot = None;
        return Some("{}".into());
    }
    let mobile = slot.as_mut()?;
    let endpoint = &mut mobile.endpoint;
    let mut action = None;
    let mut error = None;
    match op {
        "view" => {}
        "forget" => endpoint.forget(false),
        "forgetAll" => endpoint.forget(true),
        "join" => error = endpoint.open(value).err(),
        "addDevice" => error = endpoint.add(value).err(),
        "discover" => endpoint.discover(true),
        "disable" => endpoint.discover(false),
        "stop" => endpoint.disconnect(),
        "selectDevice" => {
            let (session, external) = serde_json::from_str::<(u64, bool)>(value).ok()?;
            if session != endpoint.session || (external && endpoint.view().1.is_none()) {
                error = Some("Device changed");
            } else {
                endpoint.select(session, external);
                mobile.selected = external.then_some(session);
            }
        }
        "confirm" => endpoint.link.confirm(value),
        "rows" => {
            let (session, catalog, offset): (u64, u64, usize) = serde_json::from_str(value).ok()?;
            if session != endpoint.session {
                return Some("{}".into());
            }
            return Some(json!({"rows":endpoint.link.rows(catalog,offset)}).to_string());
        }
        "send" => {
            let (session, revision, request): (u64, u64, Action) =
                serde_json::from_str(value).ok()?;
            if mobile.selected != Some(session)
                || session != endpoint.session
                || !endpoint.link.send(revision, request)
            {
                error = Some("Busy or track changed");
            }
        }
        "art" => {
            if !value.is_empty() && resolibre_link::pixels(value).is_none() {
                return None;
            }
            mobile.local_cover = Some(value.into());
            return Some("{}".into());
        }
        "tick" => {
            endpoint.poll();
            if !value.is_empty() {
                let mut state = serde_json::from_str::<State>(value).ok()?;
                state.cover = mobile.local_cover.clone();
                state.title = resolibre_link::label(&state.title);
                state.artist = resolibre_link::label(&state.artist);
                for row in &mut state.queue {
                    row.title = resolibre_link::label(&row.title);
                }
                action = endpoint.link.update(state);
            }
        }
        _ => return None,
    }
    let (status, peer) = endpoint.view();
    if peer.is_some() && endpoint.external() {
        mobile.selected = Some(endpoint.session);
    }
    let (address, warning) = endpoint.network();
    let (pairings, storage) = endpoint.pairings();
    let cover = peer.as_ref().and_then(|view| view.cover.clone());
    let changed = match (&mobile.peer_cover, &cover) {
        (Some(old), Some(new)) => !Arc::ptr_eq(old, new),
        (None, None) => false,
        _ => true,
    };
    let mut response = json!({"status":status,"peer":peer,"action":action,"error":error,
        "suggestions":endpoint.suggestions(),"discovering":endpoint.discovering,
        "address":address,"warning":warning,"pairings":pairings,"storage":storage,
        "incoming":endpoint.incoming,"device":endpoint.link.device(),"notice":endpoint.notice,
        "session":endpoint.session,"external":mobile.selected==Some(endpoint.session),
        "remoteSelected":mobile.selected.is_some(),"offset":endpoint.link.offset(),"loaded":endpoint.link.loaded()
    });
    if changed {
        response["art"] = json!(cover.as_deref().unwrap_or_default());
        mobile.peer_cover = cover;
    }
    Some(response.to_string())
}
