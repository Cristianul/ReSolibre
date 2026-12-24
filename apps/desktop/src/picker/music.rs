//! One explorer for local volumes, mounted folders and authenticated network locations.

mod automatic;
pub(crate) use automatic::AutoLogin;
mod folder;
pub(crate) mod history;
mod service;
pub(crate) use service::Browser;

use super::places;
use crate::{MusicEntry, MusicPicker, MusicPlace};
use folder::Folder;
use history::{Login, Recent};
use resolibre_audio::network::{Directory, NetworkImport, NetworkTrack};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::thread::JoinHandle;
use std::time::Instant;

pub(crate) enum Choice {
    Files(Vec<PathBuf>),
    Folder(Vec<PathBuf>),
    Network(NetworkImport),
    Preview(NetworkTrack),
    Library,
    ShowService,
    ImportDecision(i32),
    Reconnect(Directory),
    Resume((u64, u64), Directory),
}

enum Request {
    Recent,
    Forget,
    Connect(Login),
    Browse(Folder),
    Expand(Folder),
    Files(Folder, Vec<String>),
}

enum Response {
    Recent(Option<Recent>),
    Service(Vec<Directory>, Option<&'static str>),
    Listed(Folder, Vec<(String, bool)>, Option<&'static str>),
    Accepted(Choice),
}

impl Request {
    /// Run blocking filesystem and network calls on a single cancellable worker.
    fn read(
        self,
        cancel: &AtomicBool,
        profile: Option<&Path>,
        found: &AtomicUsize,
    ) -> Result<Response, &'static str> {
        let choice = match self {
            Self::Recent => {
                return Recent::load_for_picker(profile.ok_or("Profile unavailable")?)
                    .map(Response::Recent);
            }
            Self::Forget => {
                history::forget(profile.ok_or("Profile unavailable")?)?;
                return Ok(Response::Recent(None));
            }
            Self::Connect(mut login) => {
                let directory = login.connect(profile)?;
                if resolibre_audio::network::is_jellyfin(directory.address()) {
                    let libraries = directory.music_views(cancel)?;
                    if cancel.load(Ordering::Acquire) {
                        return Err("Cancelled");
                    }
                    let warning =
                        profile.and_then(|path| login.commit(path, directory.address()).err());
                    return Ok(Response::Service(libraries, warning));
                }
                return Self::list(Folder::Remote(directory), Some(login), cancel, profile);
            }
            Self::Browse(folder) => return Self::list(folder, None, cancel, profile),
            Self::Expand(folder) => folder.expand(cancel, found)?,
            Self::Files(folder, names) => folder.files(names)?,
        };
        Ok(Response::Accepted(choice))
    }

    /// Save only confirmed remote destinations. A locked vault never discards a usable listing.
    fn list(
        folder: Folder,
        login: Option<Login>,
        cancel: &AtomicBool,
        profile: Option<&Path>,
    ) -> Result<Response, &'static str> {
        let entries = folder.list(cancel)?;
        if cancel.load(Ordering::Acquire) {
            return Err("Cancelled");
        }
        let mut warning = None;
        if let Folder::Remote(directory) = &folder
            && let Some(profile) = profile
        {
            let result = match login {
                Some(login) => login.commit(profile, directory.address()),
                None => Recent::navigate(profile, directory.address()),
            };
            warning = result.err();
        }
        Ok(Response::Listed(folder, entries, warning))
    }
}

#[derive(Default)]
struct Dialog {
    service: Option<service::Browser>,
    resume_service: bool,
    profile: Option<PathBuf>,
    entries: Vec<(String, bool)>,
    job: Option<JoinHandle<Result<Response, &'static str>>>,
    cancel: Arc<AtomicBool>,
    found: Arc<AtomicUsize>,
    scan_start: Option<Instant>,
    listing: Option<Folder>,
    choice: Option<Choice>,
    resume: Option<((u64, u64), PathBuf)>,
    retry_saved: bool,
    offer: bool,
}

/// Split only the authority, keeping a remembered music folder intact.
fn server_parts(address: &str) -> (&str, &str, &str) {
    let location = address.split_once("://").map_or(address, |(_, rest)| rest);
    let scheme = &address[..address.len() - location.len()];
    let (authority, _) = location.split_once('/').unwrap_or((location, ""));
    (scheme, authority, &location[authority.len()..])
}

/// Only numeric suffixes can be moved between the address and the port field.
fn inline_port(authority: &str) -> Option<(&str, &str)> {
    let (host, port) = authority.split_once(':')?;
    if port.bytes().all(|byte| byte.is_ascii_digit()) {
        return Some((host, port));
    }
    None
}

/// Show the effective port when the separate editor is empty.
fn port_hint(prefix: &str, address: &str) -> String {
    let (scheme, authority, _) = server_parts(address);
    if let Some((_, port)) = inline_port(authority) {
        return port.to_owned();
    }
    let transport = match scheme {
        "" | "http://" | "https://" => prefix,
        _ => scheme,
    };
    resolibre_audio::network::jellyfin_default_port(transport.trim_end_matches("://"))
        .map(|port| port.to_string())
        .unwrap_or_default()
}

/// Apply a separate port only after checking that it cannot change the host or path.
fn with_jellyfin_port(address: String, port: &str) -> Result<String, &'static str> {
    if !resolibre_audio::network::is_jellyfin(&address) {
        return Ok(address);
    }
    let (scheme, authority, path) = server_parts(&address);
    if port.is_empty() {
        if authority.contains(':') {
            return Ok(address);
        }
        // Persist the actual destination so future default changes cannot move a login.
        let default = port_hint(scheme, &address);
        return Ok(format!("{scheme}{authority}:{default}{path}"));
    }
    if !port.bytes().all(|byte| byte.is_ascii_digit()) || !matches!(port.parse::<u16>(), Ok(1..)) {
        return Err("Enter a port between 1 and 65535");
    }
    let host = inline_port(authority).map_or(authority, |(host, _)| host);
    if host.contains(':') {
        return Err("Check the server address and port");
    }
    Ok(format!("{scheme}{host}:{port}{path}"))
}

/// Accept a pasted web origin only in the matching Jellyfin transport mode.
fn jellyfin_origin(prefix: &str, address: &str) -> Result<String, &'static str> {
    let (scheme, location) = address.split_once("://").ok_or("Enter a server address")?;
    if !matches!(
        (prefix, scheme),
        ("jellyfin://", "https") | ("jellyfin+http://", "http")
    ) {
        return Err("Choose the matching HTTP or HTTPS button first");
    }

    let authority = location.strip_suffix('/').unwrap_or(location);
    if authority.contains('/') {
        return Err("Enter the Jellyfin server address without a path");
    }
    Ok(format!("{prefix}{authority}"))
}

impl Dialog {
    /// Interpret a bare host only in Network mode. An explicit scheme always wins.
    fn browse(&self, window: &MusicPicker, address: &str) -> Result<Request, &'static str> {
        if let Some(folder) = &self.listing
            && folder.address() == address
            && window.get_location() == address
        {
            return Ok(Request::Browse(folder.clone()));
        }
        let prefix = window.get_prefix();
        let address = if resolibre_audio::network::is_jellyfin(&prefix)
            && (address.starts_with("https://") || address.starts_with("http://"))
        {
            jellyfin_origin(&prefix, address)?
        } else if !prefix.is_empty()
            && !address.contains("://")
            && !Path::new(address).is_absolute()
        {
            format!("{prefix}{address}")
        } else {
            address.to_owned()
        };
        if !resolibre_audio::network::is_remote(Path::new(&address)) {
            return Folder::parse(&address, &window.get_account(), &window.get_password())
                .map(Request::Browse);
        }
        let login = Login {
            address: with_jellyfin_port(address, &window.get_port())?,
            account: window.get_account().to_string(),
            password: window.get_password().to_string(),
            saved: window.get_saved(),
            remember: window.get_remember(),
        };
        if !login.saved {
            Directory::new(&login.address, &login.account, &login.password)?;
        }
        Ok(Request::Connect(login))
    }

    /// Double-click and Enter navigate. The remote Open button imports the selected folder.
    fn open(&self, window: &MusicPicker, add: bool, enter: bool) -> Result<Request, &'static str> {
        let address = window.get_path();
        if address != window.get_location() || self.listing.is_none() {
            return match self.browse(window, &address)? {
                Request::Browse(Folder::Local(path)) => Ok(Request::Expand(Folder::Local(path))),
                request => Ok(request),
            };
        }
        let folder = self.listing.clone().ok_or("Choose a folder")?;
        if window.get_count() == 0 {
            if !window.get_filter().is_empty() {
                return Err("Select a result or clear the filter");
            }
            return Ok(Request::Expand(folder));
        }
        if window.get_count() as usize > resolibre_core::queue::MAX_QUEUE_ITEMS {
            return Err(resolibre_audio::session::TRACK_LIMIT);
        }
        let mut files = Vec::new();
        for row in window.get_rows().iter().filter(|row| row.selected) {
            if row.folder {
                let child = folder.child(&row.name)?;
                return Ok(if add || (!enter && matches!(folder, Folder::Remote(_))) {
                    Request::Expand(child)
                } else {
                    Request::Browse(child)
                });
            }
            files.push(row.name.to_string());
        }
        Ok(Request::Files(folder, files))
    }

    /// Keep a failed request visible without closing or importing the previous folder.
    fn start(&mut self, window: &MusicPicker, request: Result<Request, &'static str>, offer: bool) {
        if self.job.is_some() || self.cancel.load(Ordering::Acquire) {
            return;
        }
        self.offer = offer;
        if let Ok(Request::Browse(folder @ Folder::Local(_))) = &request {
            window.set_path(folder.address().into());
        }
        if request.is_ok() {
            window.set_password("".into());
        }
        let scanning = matches!(request, Ok(Request::Expand(_)));
        self.found.store(0, Ordering::Relaxed);
        let found = self.found.clone();
        let profile = self.profile.clone();
        let cancel = self.cancel.clone();
        let result = request.and_then(|request| {
            std::thread::Builder::new()
                .name("music-picker".into())
                .spawn(move || request.read(&cancel, profile.as_deref(), &found))
                .map_err(|_| "Cannot start folder reader")
        });
        match result {
            Ok(worker) => {
                self.job = Some(worker);
                self.scan_start = scanning.then(Instant::now);
                window.set_scanning(scanning);
                window.set_found(0);
                window.set_elapsed(0);
                window.set_error("".into());
                window.set_busy(true);
            }
            Err(error) => window.set_error(error.into()),
        }
    }

    /// Consume a user-confirmed result exactly once. Closing independently cancels the worker.
    fn accept(&mut self, window: &MusicPicker, choice: Choice) {
        self.choice = Some(choice);
        let _ = window.hide();
    }

    /// Only join completed reads. A close before acceptance always returns cancellation.
    fn poll(&mut self, window: &MusicPicker) {
        if let Some(start) = self.scan_start {
            window.set_found(self.found.load(Ordering::Relaxed) as i32);
            window.set_elapsed(start.elapsed().as_secs() as i32);
        }
        if self.job.as_ref().is_none_or(|job| !job.is_finished()) {
            return;
        }
        let Some(job) = self.job.take() else { return };
        window.set_busy(false);
        window.set_scanning(false);
        self.scan_start = None;
        let result = job.join().unwrap_or(Err("Folder reader stopped"));
        if self.cancel.load(Ordering::Acquire) {
            // Stop scan keeps the last listing. Closing the picker retires it altogether.
            if window.window().is_visible() {
                self.cancel.store(false, Ordering::Release);
            }
            return;
        }
        match result {
            Err(error) => {
                if self.resume.is_some() {
                    self.retry_saved = false;
                    window.set_saved(false);
                    let _ = window.show();
                }
                window.set_error(error.into());
            }
            Ok(Response::Recent(recent)) => {
                // A manual shortcut may only prefill its own kind of location.
                // Playback recovery instead follows the requested track's exact origin.
                let jellyfin = window.get_jellyfin();
                let recent = recent.filter(|login| {
                    self.resume.is_some()
                        || resolibre_audio::network::is_jellyfin(&login.address) == jellyfin
                });
                let retry = std::mem::take(&mut self.retry_saved)
                    && self.resume.as_ref().is_some_and(|(_, path)| {
                        recent.as_ref().is_some_and(|login| {
                            login.covers(path) && (login.saved || login.account.is_empty())
                        })
                    });
                window.set_recent(recent.is_some());
                let recent = if let Some((_, path)) = &self.resume {
                    Recent::for_track(recent, path)
                } else {
                    recent
                };
                let recent = recent.unwrap_or(Recent {
                    address: if jellyfin { "jellyfin://" } else { "smb://" }.into(),
                    account: String::new(),
                    saved: false,
                });
                window.set_prefix(
                    recent
                        .address
                        .split_once("://")
                        .map(|(scheme, _)| format!("{scheme}://"))
                        .unwrap_or_default()
                        .into(),
                );
                window.set_port("".into());
                window.set_path(recent.address.into());
                window.set_account(recent.account.into());
                window.set_remember(recent.saved);
                window.set_saved(recent.saved);
                if retry {
                    let request = self.browse(window, &window.get_path());
                    self.start(window, request, false);
                } else if self.resume.is_some() {
                    let _ = window.show();
                }
            }
            Ok(Response::Service(libraries, warning)) => {
                if let Some((request, path)) = &self.resume {
                    if let Some(library) = libraries.into_iter().find(|library| {
                        path.to_str()
                            .is_some_and(|text| text.starts_with(library.address()))
                    }) {
                        self.accept(window, Choice::Resume(*request, library));
                    } else {
                        window.set_error("This account cannot access the saved library".into());
                        let _ = window.show();
                    }
                    return;
                }
                match service::Browser::open(libraries, warning) {
                    Ok(browser) => {
                        self.service = Some(browser);
                        window.set_saved(false);
                        window.set_recent(self.profile.is_some());
                        let _ = window.hide();
                    }
                    Err(message) => window.set_error(message.into()),
                }
            }
            Ok(Response::Listed(folder, entries, warning)) => {
                if let Some((request, path)) = &self.resume
                    && let Folder::Remote(directory) = &folder
                    && !directory.is_server()
                    && path
                        .to_str()
                        .is_some_and(|text| text.starts_with(directory.address()))
                {
                    self.accept(window, Choice::Resume(*request, directory.clone()));
                    return;
                }
                show_listing(window, &folder, &entries);
                if let Some(message) = warning {
                    window.set_error(message.into());
                }
                self.entries = entries;
                self.listing = Some(folder);
            }
            Ok(Response::Accepted(choice)) => self.accept(window, choice),
        }
    }
}

/// Reset selection on every navigation, including a refresh of the same folder.
fn show_listing(window: &MusicPicker, folder: &Folder, entries: &[(String, bool)]) {
    window.set_filter("".into());
    window.set_can_up(folder.parent().is_some());
    window.set_server(matches!(folder, Folder::Remote(directory) if directory.is_server()));
    window.set_port("".into());
    window.set_path(folder.address().into());
    window.set_location(folder.address().into());
    filter_rows(window, entries, "");
    window.set_account("".into());
    window.set_saved(false);
    window.set_remember(false);
}

/// Filter the bounded current listing locally and drop selections hidden by a query.
fn filter_rows(window: &MusicPicker, entries: &[(String, bool)], value: &str) {
    let query = value.to_lowercase();
    let location = window.get_location();
    let mut rows = Vec::new();
    for hidden in [false, true] {
        for (name, folder) in entries {
            let label = resolibre_audio::network::entry_label(&location, name);
            if name.starts_with('.') != hidden
                || (!query.is_empty() && !label.to_lowercase().contains(&query))
            {
                continue;
            }
            rows.push(MusicEntry {
                name: name.as_str().into(),
                label: label.into(),
                folder: *folder,
                selected: false,
            });
        }
    }
    window.set_rows(ModelRc::new(VecModel::from(rows)));
    window.set_count(0);
    window.set_current(-1);
}

/// Select a directory exclusively or toggle/range-select tracks without mixing in folders.
fn select(window: &MusicPicker, index: i32, toggle: bool, extend: bool) {
    let rows = window.get_rows();
    let target = rows.row_data(index as usize);
    let files = target.as_ref().is_some_and(|row| !row.folder);
    let previous = window.get_current();
    let range = previous.min(index)..=previous.max(index);
    let mut count = 0;
    for (number, mut row) in rows.iter().enumerate() {
        let selected = if files && !row.folder && extend && previous >= 0 {
            range.contains(&(number as i32))
        } else if files && !row.folder && toggle {
            row.selected != (number as i32 == index)
        } else {
            number as i32 == index
        };
        count += i32::from(selected);
        if selected != row.selected {
            row.selected = selected;
            rows.set_row_data(number, row);
        }
    }
    window.set_current(if count == 0 { -1 } else { index });
    window.set_count(count);
    window.set_error("".into());
}

/// Share selection and navigation between keyboard, mouse and accessible actions.
fn connect(window: &MusicPicker, dialog: &Rc<RefCell<Dialog>>) {
    let weak = window.as_weak();
    let owner = dialog.clone();
    window.on_stop_scan(move || {
        let state = owner.borrow();
        if state.scan_start.is_some() {
            state.cancel.store(true, Ordering::Release);
        }
    });
    let owner = dialog.clone();
    window.on_cancel(move || {
        let mut state = owner.borrow_mut();
        state.cancel.store(true, Ordering::Release);
        state.choice = None;
        if let Some(service) = &mut state.service {
            service.return_to_login = false;
            service.close();
        }
        state.listing = None;
        if let Some(window) = weak.upgrade() {
            window.set_account("".into());
            window.set_password("".into());
            let _ = window.hide();
        }
    });
    let weak = window.as_weak();
    window.window().on_close_requested(move || {
        if let Some(window) = weak.upgrade() {
            window.invoke_cancel();
        }
        slint::CloseRequestResponse::KeepWindowShown
    });
    let weak = window.as_weak();
    window.on_select(move |index, toggle, extend| {
        if let Some(window) = weak.upgrade() {
            select(&window, index, toggle, extend);
        }
    });
    let weak = window.as_weak();
    let owner = dialog.clone();
    window.on_invalidate(move || {
        if let Some(window) = weak.upgrade() {
            let mut state = owner.borrow_mut();
            state.listing = None;
            state.entries.clear();
            // A pasted IPv4 address can open SMB directly even from a local listing.
            let address = window.get_path();
            let (scheme, authority, _) = server_parts(&address);
            if authority.contains(':') || matches!(scheme, "http://" | "https://") {
                window.set_port("".into());
            }
            let host = address.split(['/', ':']).next().unwrap_or_default();
            if Path::new(address.as_str()).is_absolute() {
                window.set_prefix("".into());
            } else if window.get_prefix().is_empty() && host.parse::<std::net::Ipv4Addr>().is_ok() {
                window.set_prefix("smb://".into());
            }
            window.set_server(false);
            window.set_filter("".into());
            window.set_location("".into());
            window.set_count(0);
            window.set_current(-1);
            window.set_rows(ModelRc::default());
            window.set_error("".into());
        }
    });
    connect_history(window, dialog);
    connect_navigation(window, dialog);
    connect_remote(window, dialog);
}

/// Network and Jellyfin open their respective login forms. Only a scoped Play request can retry a saved login.
fn connect_history(window: &MusicPicker, dialog: &Rc<RefCell<Dialog>>) {
    let owner = dialog.clone();
    let weak = window.as_weak();
    window.on_network(move || {
        if let Some(window) = weak.upgrade() {
            let mut state = owner.borrow_mut();
            if window.get_jellyfin() && state.resume_service && state.resume.is_none() {
                state.choice = Some(Choice::ShowService);
            } else if state.profile.is_some() {
                state.start(&window, Ok(Request::Recent), false);
            }
        }
    });
    let owner = dialog.clone();
    let weak = window.as_weak();
    window.on_forget(move || {
        if let Some(window) = weak.upgrade() {
            owner
                .borrow_mut()
                .start(&window, Ok(Request::Forget), false);
        }
    });
    let owner = dialog.clone();
    let weak = window.as_weak();
    window.on_filter_rows(move |query| {
        if let Some(window) = weak.upgrade() {
            filter_rows(&window, &owner.borrow().entries, &query);
        }
    });
}

/// Resolve path entry, parent navigation and selection against the active listing.
fn connect_navigation(window: &MusicPicker, dialog: &Rc<RefCell<Dialog>>) {
    let weak = window.as_weak();
    let owner = dialog.clone();
    window.on_port_hint(|prefix, address| port_hint(&prefix, &address).into());
    let picker = window.as_weak();
    window.on_port_edited(move || {
        let Some(window) = picker.upgrade() else {
            return;
        };
        let address = window.get_path();
        let (scheme, authority, path) = server_parts(&address);
        // Keep only one explicit port visible, even for a pasted URL or saved address.
        if let Some((host, _)) = inline_port(authority) {
            window.set_path(format!("{scheme}{host}{path}").into());
        }
        window.set_error("".into());
    });
    window.on_browse(move |address| {
        if let Some(window) = weak.upgrade() {
            let mut state = owner.borrow_mut();
            let request = state.browse(&window, &address);
            state.start(&window, request, false);
        }
    });
    let weak = window.as_weak();
    let owner = dialog.clone();
    window.on_up(move || {
        if let Some(window) = weak.upgrade() {
            let mut state = owner.borrow_mut();
            if let Some(parent) = state.listing.as_ref().and_then(Folder::parent) {
                state.start(&window, Ok(Request::Browse(parent)), false);
            }
        }
    });
    window.on_enter(open_action(window, dialog, false, true));
    window.on_open(open_action(window, dialog, false, false));
    window.on_add(open_action(window, dialog, true, false));
}

/// Use the same selection for Open and the explicit Add/Replace menu.
fn open_action(
    window: &MusicPicker,
    dialog: &Rc<RefCell<Dialog>>,
    offer: bool,
    enter: bool,
) -> impl Fn() + 'static {
    let weak = window.as_weak();
    let owner = dialog.clone();
    move || {
        if let Some(window) = weak.upgrade() {
            let mut state = owner.borrow_mut();
            let request = state.open(&window, offer, enter);
            state.start(&window, request, offer);
        }
    }
}

/// Bind preview and reconnect to the visible remote listing, never to unsubmitted drafts.
fn connect_remote(window: &MusicPicker, dialog: &Rc<RefCell<Dialog>>) {
    let weak = window.as_weak();
    let owner = dialog.clone();
    window.on_reconnect(move || {
        if let Some(window) = weak.upgrade() {
            let mut state = owner.borrow_mut();
            if let Some(Folder::Remote(folder)) = state.listing.clone()
                && window.get_path() == folder.address()
                && !folder.is_server()
                && !window.get_busy()
            {
                state.accept(&window, Choice::Reconnect(folder));
            }
        }
    });
    let weak = window.as_weak();
    let owner = dialog.clone();
    window.on_preview(move || {
        if let Some(window) = weak.upgrade() {
            let mut state = owner.borrow_mut();
            if let Some(Folder::Remote(folder)) = &state.listing
                && window.get_path() == folder.address()
                && !folder.is_server()
                && !window.get_busy()
                && let Some(row) = window.get_rows().row_data(window.get_current() as usize)
                && row.selected
                && !row.folder
                && window.get_count() == 1
                && let Ok(track) = folder.play(&row.name)
            {
                state.accept(&window, Choice::Preview(track));
            }
        }
    });
}

/// Keep the explorer and its login in memory in the player, away from stdout and process arguments.
pub(crate) struct Explorer {
    pub window: MusicPicker,
    dialog: Rc<RefCell<Dialog>>,
    pub append: bool,
}

impl Explorer {
    /// Allow the Library to return to an authenticated browser without another login.
    pub fn service_active(&self) -> bool {
        self.dialog
            .borrow()
            .service
            .as_ref()
            .is_some_and(service::Browser::visible)
    }

    /// Return the live catalog when its native view closes, freeing the ordinary file picker.
    pub fn take_hidden_service(&self, tray: bool) -> Option<Browser> {
        let mut state = self.dialog.borrow_mut();
        let browser = state.service.as_ref()?;
        if tray {
            browser.hide();
        }
        if browser.active() && !browser.visible() {
            return state.service.take();
        }
        None
    }

    /// Offer the existing catalog only through the Jellyfin shortcut, never on a playback retry.
    pub fn allow_service_resume(&self, available: bool) {
        self.dialog.borrow_mut().resume_service = available;
    }

    /// Restore the same model, login and navigation stack without another server request.
    pub fn resume_service(&self, browser: Browser) {
        browser.present();
        let _ = self.window.hide();
        self.dialog.borrow_mut().service = Some(browser);
    }

    /// Keep the shared Library decision on top of the modeless service.
    pub fn import_menu(&self, visible: bool) {
        if let Some(browser) = self.dialog.borrow_mut().service.as_mut() {
            browser.import_menu(visible);
        }
    }

    /// Raise the service without changing its current page or loading another request.
    pub fn present_service(&self) {
        if let Some(browser) = self.dialog.borrow().service.as_ref() {
            browser.present();
        }
    }

    /// Project the foreground catalog through the same filter as the hidden session.
    pub fn service_page(&self) -> Option<resolibre_link::ServicePage> {
        self.dialog.borrow().service.as_ref()?.remote_page()
    }

    /// Queue a paired gesture alongside local window gestures.
    pub fn browse(&self, page: u64, intent: resolibre_link::Browse) {
        if let Some(browser) = self.dialog.borrow_mut().service.as_mut() {
            browser.browse(page, intent);
        }
    }

    /// Open one modeless chooser. Discovered locations never trigger a share connection.
    pub fn show(main: &crate::PlayerWindow, append: bool) -> Result<Self, &'static str> {
        let profile = if cfg!(test) {
            None
        } else {
            crate::profile_storage::default_directory().ok()
        };
        Self::create(main, append, None, profile)
    }

    /// Start at the offline track's folder instead of the local home directory.
    pub fn reconnect(
        main: &crate::PlayerWindow,
        request: (u64, u64),
        path: PathBuf,
        profile: Option<PathBuf>,
    ) -> Result<Self, &'static str> {
        Self::create(main, false, Some((request, path)), profile)
    }

    /// Own the same cancellable login and directory worker for Open and reconnect.
    fn create(
        main: &crate::PlayerWindow,
        append: bool,
        resume: Option<((u64, u64), PathBuf)>,
        profile: Option<PathBuf>,
    ) -> Result<Self, &'static str> {
        let window = MusicPicker::new().map_err(|_| "Cannot create music chooser")?;
        let dialog = Rc::new(RefCell::new(Dialog::default()));
        dialog.borrow_mut().profile = profile;
        connect(&window, &dialog);
        connect_drag(&window, main);
        let paths = places::locations();
        let shortcuts = paths
            .iter()
            .map(|path| MusicPlace {
                label: places::label(path).into(),
                path: path.to_string_lossy().as_ref().into(),
            })
            .collect::<Vec<_>>();
        window.set_places(ModelRc::new(VecModel::from(shortcuts)));
        let retry = resume.is_some() && dialog.borrow().profile.is_some();
        if !retry {
            window.show().map_err(|_| "Cannot show music chooser")?;
        }
        // Compiled UI tests supply their own isolated directory after opening the window.
        if let Some((request, path)) = resume {
            if let Some(recent) = Recent::for_track(None, &path) {
                window.set_port("".into());
                window.set_path(recent.address.into());
            }
            dialog.borrow_mut().resume = Some((request, path));
            dialog.borrow_mut().retry_saved = retry;
            window.invoke_network();
        } else if !cfg!(test)
            && let Some(home) = std::env::home_dir()
            && let Some(address) = home.to_str()
        {
            window.invoke_browse(address.into());
        }
        Ok(Self {
            window,
            dialog,
            append,
        })
    }

    /// Poll a single operation without blocking the player event loop.
    pub fn poll(&self) -> Option<(Choice, bool)> {
        let mut state = self.dialog.borrow_mut();
        state.poll(&self.window);
        if let Some(service) = &mut state.service {
            let selection = service.poll();
            if service.finished() {
                if service.return_to_login {
                    let _ = self.window.show();
                }
                state.service = None;
            }
            return selection.map(|choice| (choice, false));
        }
        state.choice.take().map(|choice| (choice, state.offer))
    }

    /// Retire the window only after any outstanding operation has been reaped.
    pub fn finished(&self) -> bool {
        let state = self.dialog.borrow();
        !self.window.window().is_visible() && state.job.is_none() && state.service.is_none()
    }
}

impl Drop for Explorer {
    /// Exceptional teardown still owns any worker. Normal exit drains it through poll.
    fn drop(&mut self) {
        let mut state = self.dialog.borrow_mut();
        state.cancel.store(true, Ordering::Release);
        if let Some(worker) = state.job.take() {
            let _ = worker.join();
        }
    }
}

/// Translate a release outside the chooser to physical desktop coordinates on supported hosts.
fn connect_drag(window: &MusicPicker, main: &crate::PlayerWindow) {
    use slint::winit_030::WinitWindowAccessor;
    let weak = window.as_weak();
    let player = main.as_weak();
    window.on_release_row(move |x, y| {
        let (Some(window), Some(main)) = (weak.upgrade(), player.upgrade()) else {
            return;
        };
        let surface = window.window();
        let scale = surface.scale_factor();
        let (x, y) = (x * scale, y * scale);
        if (0.0..surface.size().width as f32).contains(&x)
            && (0.0..surface.size().height as f32).contains(&y)
        {
            return;
        }
        if let Some(Ok(origin)) = surface.with_winit_window(|native| native.inner_position())
            && window.get_count() > 0
            && main.invoke_over_library(x + origin.x as f32, y + origin.y as f32)
        {
            window.invoke_add();
        }
    });
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
