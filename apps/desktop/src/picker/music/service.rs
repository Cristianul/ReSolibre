//! Modeless music-service window. One active worker and one pending page per login.

use super::{Choice, Directory};
use crate::{MusicService, ServiceRow};
use resolibre_audio::network::{
    NetworkImport,
    catalog::{Item, PAGE_SIZE, Query, Row, Thumbnail, Update},
    entry_label,
};
use slint::{ComponentHandle, Image, Model, Rgba8Pixel, SharedPixelBuffer, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
    mpsc,
};
use std::thread::JoinHandle;

enum Action {
    Section(i32),
    Library(i32),
    Search(String),
    Back,
    Reload,
    Page(i32),
    Activate(i32),
    Add(i32),
    Disconnect,
    ShowLibrary,
    ImportDecision(i32),
}

struct View {
    query: Query,
    heading: String,
    offset: usize,
}

impl View {
    /// Start a new section or drill-down at its first result.
    fn new(query: Query, heading: &str) -> Self {
        Self {
            query,
            heading: heading.into(),
            offset: 0,
        }
    }
}

struct Job {
    cancel: Arc<AtomicBool>,
    messages: mpsc::Receiver<Message>,
    progress: Arc<AtomicUsize>,
    handle: JoinHandle<Result<Option<NetworkImport>, &'static str>>,
}

enum Message {
    Page(usize, Vec<Row>),
    Art(usize, SharedPixelBuffer<Rgba8Pixel>),
}

static NEXT_PAGE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub(crate) struct Browser {
    page: u64,
    window: MusicService,
    libraries: Vec<Directory>,
    library: usize,
    views: Vec<View>,
    rows: Vec<Row>,
    covers: Vec<Option<SharedPixelBuffer<Rgba8Pixel>>>,
    model: Rc<VecModel<ServiceRow>>,
    action: Rc<RefCell<Option<Action>>>,
    job: Option<Job>,
    pending: bool,
    closing: bool,
    pub return_to_login: bool,
}

impl Browser {
    /// Closing the native window hides the shared page. Only disconnect ends its session.
    pub fn active(&self) -> bool {
        !self.closing
    }

    /// Keep a session alive while the player is in the tray.
    pub fn hide(&self) {
        let _ = self.window.hide();
    }

    /// Report a rejected background request to the paired view.
    pub fn unavailable(&self) {
        self.window.set_notice("".into());
        self.window
            .set_error("Library busy. Try again on this PC.".into());
    }

    /// Distinguish the foreground picker from a background session.
    pub fn visible(&self) -> bool {
        self.window.window().is_visible()
    }

    /// Bring the existing catalog back above the queue.
    pub fn present(&self) {
        if self.active() {
            crate::window_snap::present(self.window.window());
        }
    }

    /// Invalidate outstanding page gestures on both edges of an import decision.
    pub fn import_menu(&mut self, visible: bool) {
        self.page = NEXT_PAGE.fetch_add(1, Ordering::Relaxed);
        self.window.set_import_menu(visible);
        self.window.set_notice("".into());
    }

    /// Release remote navigation after a Library confirmation on the main window.
    pub fn finish_decision(&mut self) {
        if self.window.get_import_menu() {
            self.import_menu(false);
        }
    }

    /// Send display labels only. Connection data and item identities stay here.
    pub fn remote_page(&self) -> Option<resolibre_link::ServicePage> {
        use resolibre_link::service_label;
        if self.closing || self.library >= 12 {
            return None;
        }
        let libraries = self
            .window
            .get_libraries()
            .iter()
            .take(12)
            .map(|name| service_label(&name))
            .collect();
        let rows = self
            .rows
            .iter()
            .map(|r| resolibre_link::ServiceRow {
                title: service_label(&r.title),
                detail: service_label(&r.detail),
                seconds: r.seconds,
                playable: matches!(r.item, Item::Song(_)),
                collection: matches!(r.item, Item::Collection(_)),
            })
            .collect();
        Some(resolibre_link::ServicePage {
            page: self.page,
            heading: if self.window.get_import_menu() {
                "Choose Add or Replace all on PC".into()
            } else {
                service_label(&self.window.get_heading())
            },
            libraries,
            library: self.library,
            section: self.window.get_section(),
            offset: self.window.get_offset() as usize,
            total: self.window.get_total() as usize,
            busy: self.window.get_busy() || self.window.get_import_menu(),
            failed: !self.window.get_error().is_empty(),
            back: self.window.get_can_back(),
            rows,
        })
    }

    /// Prefer pending local input and consume each remote page reference once.
    pub fn browse(&mut self, page: u64, intent: resolibre_link::Browse) {
        use resolibre_link::Browse;
        if self.action.borrow().is_some()
            || !self.remote_page().is_some_and(|s| s.accepts(page, &intent))
        {
            return;
        }
        self.page = NEXT_PAGE.fetch_add(1, Ordering::Relaxed);
        *self.action.borrow_mut() = Some(match intent {
            Browse::Section(i) => Action::Section(i.into()),
            Browse::Library(i) => Action::Library(i as i32),
            Browse::Activate(i) => Action::Activate(i as i32),
            Browse::Search(term) => Action::Search(term),
            Browse::Move(i) => Action::Page(i.into()),
            Browse::Back => Action::Back,
            Browse::Reload => Action::Reload,
            Browse::Add => Action::Add(-1),
        });
    }

    /// Open directly on Albums. Only the authenticated music views populate the selector.
    pub fn open(libraries: Vec<Directory>, warning: Option<&str>) -> Result<Self, &'static str> {
        let browser = Self::hidden(libraries)?;
        browser
            .window
            .set_notice(warning.unwrap_or_default().into());
        browser
            .window
            .show()
            .map_err(|_| "Cannot show music browser")?;
        Ok(browser)
    }

    /// Build the same page for a paired device without mapping a desktop window.
    pub(super) fn hidden(libraries: Vec<Directory>) -> Result<Self, &'static str> {
        if libraries.is_empty() {
            return Err("No music libraries available");
        }
        let window = MusicService::new().map_err(|_| "Cannot create music browser")?;
        let names = libraries
            .iter()
            .map(|directory| {
                let address = directory.address();
                let name = address
                    .trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .unwrap_or_default();
                entry_label(address, name).into()
            })
            .collect::<Vec<_>>();
        window.set_libraries(Rc::new(VecModel::from(names)).into());
        let action = connect(&window);
        let mut browser = Self {
            page: 0,
            window,
            libraries,
            library: 0,
            views: Vec::new(),
            rows: Vec::new(),
            covers: Vec::new(),
            model: Rc::new(VecModel::default()),
            action,
            job: None,
            pending: false,
            closing: false,
            return_to_login: false,
        };
        browser.section(1);
        Ok(browser)
    }

    /// Keep a closing worker owned until the bounded read has observed cancellation.
    pub fn close(&mut self) {
        self.closing = true;
        self.pending = false;
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Release);
        }
        let _ = self.window.hide();
    }

    /// Retire only explicit disconnects after the worker exits.
    pub fn finished(&self) -> bool {
        self.closing && self.job.is_none()
    }

    /// Changes to the sidebar replace the navigation stack and clear the search draft.
    fn section(&mut self, index: i32) {
        let view = match index {
            0 => View::new(Query::Artists, "Artists"),
            1 => View::new(Query::Albums, "Albums"),
            2 => View::new(Query::Songs, "Songs"),
            3 => View::new(Query::Playlists, "Playlists"),
            4 => View::new(Query::Favorites, "Favorites"),
            5 => View::new(Query::Recent, "Recently Added"),
            _ => return,
        };
        self.window.set_search_text("".into());
        self.window.set_section(index);
        self.views = vec![view];
        self.load();
    }

    /// Clear stale actions immediately and coalesce navigation while an old worker exits.
    fn load(&mut self) {
        self.page = NEXT_PAGE.fetch_add(1, Ordering::Relaxed);
        let Some(view) = self.views.last() else {
            return;
        };
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Release);
        }
        self.pending = true;
        self.window.set_importing(false);
        self.rows.clear();
        self.covers.clear();
        self.model = Rc::new(VecModel::default());
        self.window.set_entries(self.model.clone().into());
        self.window.set_busy(true);
        self.window.set_error("".into());
        self.window.set_notice("".into());
        self.window.set_can_add(false);
        self.window.set_can_back(self.views.len() > 1);
        self.window
            .set_grid(matches!(view.query, Query::Albums | Query::Artist(_)));
        self.window.set_heading(view.heading.as_str().into());
        self.window.set_total(0);
        self.window.set_offset(view.offset as i32);
    }

    /// One metadata page and at most one thumbnail message per row fit without blocking.
    fn start(&mut self) {
        self.pending = false;
        let Some(view) = self.views.last() else {
            return;
        };
        let query = view.query.clone();
        let offset = view.offset;
        let library = self.libraries[self.library].clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let progress = Arc::new(AtomicUsize::new(0));
        let count = progress.clone();
        let importing = self.window.get_importing();
        let total = self.window.get_total() as usize;
        let (sender, messages) = mpsc::sync_channel(PAGE_SIZE + 1);
        let worker = std::thread::Builder::new()
            .name("music-service".into())
            .spawn(move || {
                if importing {
                    return library
                        .import_catalog(&query, total, &flag, &count)
                        .map(Some);
                }
                library.catalog_page(&query, offset, &flag, |update| {
                    let message = match update {
                        Update::Page { total, rows } => Message::Page(total, rows),
                        Update::Cover(index, bytes) => {
                            let Some(pixels) = thumbnail(&bytes) else {
                                return;
                            };
                            Message::Art(index, pixels)
                        }
                    };
                    let _ = sender.try_send(message);
                })?;
                Ok(None)
            });
        match worker {
            Ok(handle) => {
                self.job = Some(Job {
                    cancel,
                    progress,
                    messages,
                    handle,
                })
            }
            Err(_) => {
                self.window.set_importing(false);
                self.window.set_busy(false);
                self.window
                    .set_error("Cannot start music browser worker".into());
            }
        }
    }

    /// Consume only this page's responses. A stale worker never owns the current model.
    pub fn poll(&mut self) -> Option<Choice> {
        let mut selection = None;
        let action = self.action.borrow_mut().take();
        if !self.closing
            && let Some(action) = action
        {
            match self.handle(action) {
                Ok(choice) => selection = choice,
                Err(error) => self.window.set_error(error.into()),
            }
        }
        if let Some(job) = self.job.take() {
            let finished = job.handle.is_finished();
            let current = !job.cancel.load(Ordering::Acquire);
            if current {
                if self.window.get_importing() {
                    let count = job.progress.load(Ordering::Relaxed);
                    self.window
                        .set_notice(format!("Collecting songs… {count}").into());
                }
                for message in job.messages.try_iter() {
                    self.apply(message);
                }
            }
            if finished {
                let result = job.handle.join().unwrap_or(Err("Music browser stopped"));
                if current {
                    self.window.set_importing(false);
                    self.window.set_busy(false);
                    match result {
                        Ok(Some(batch)) => {
                            selection = Some(Choice::Network(batch));
                        }
                        Ok(None) => {}
                        Err(error) => self.window.set_error(error.into()),
                    }
                }
            } else {
                self.job = Some(job);
            }
        }
        if self.pending && self.job.is_none() {
            self.start();
        }
        selection
    }

    /// Replace the page once. Late covers update only the corresponding row.
    fn apply(&mut self, message: Message) {
        match message {
            Message::Page(total, rows) => {
                self.window.set_total(total as i32);
                self.window.set_busy(false);
                self.window.set_can_add(total > 0 && !rows.is_empty());
                for row in &rows {
                    self.model.push(display_row(row));
                }
                self.covers.resize(rows.len(), None);
                self.rows = rows;
            }
            Message::Art(index, pixels) => {
                if let Some(mut row) = self.model.row_data(index) {
                    self.covers[index] = Some(pixels.clone());
                    row.artwork = Image::from_rgba8(pixels);
                    row.covered = true;
                    self.model.set_row_data(index, row);
                }
            }
        }
    }

    /// Navigation stays in the service window. Playback and queue edits use the player session.
    fn handle(&mut self, action: Action) -> Result<Option<Choice>, &'static str> {
        if self.window.get_import_menu() {
            return Ok(match action {
                Action::ImportDecision(choice) => Some(Choice::ImportDecision(choice)),
                _ => None,
            });
        }
        match action {
            Action::Section(index) => self.section(index),
            Action::Library(index) if (index as usize) < self.libraries.len() => {
                self.library = index as usize;
                self.section(1);
            }
            Action::Search(term) if !term.trim().is_empty() => {
                self.window.set_section(-1);
                self.views = vec![View::new(Query::Search(term), "Search results")];
                self.load();
            }
            Action::Back if self.views.len() > 1 => {
                self.views.pop();
                self.load();
            }
            Action::Page(direction) if !self.window.get_busy() => {
                if let Some(view) = self.views.last_mut() {
                    if direction < 0 {
                        view.offset = view.offset.saturating_sub(PAGE_SIZE);
                    } else if view.offset + self.rows.len() < self.window.get_total() as usize {
                        view.offset += self.rows.len();
                    }
                    self.load();
                }
            }
            Action::Activate(index) if !self.window.get_busy() => {
                let Some(row) = self.rows.get(index as usize) else {
                    return Ok(None);
                };
                match &row.item {
                    Item::Collection(query) => {
                        if self.views.len() >= 8 {
                            return Err("Go back before opening another item");
                        }
                        self.views.push(View::new(query.clone(), &row.title));
                        self.load();
                    }
                    Item::Song(_) => {
                        let art = self.covers[index as usize]
                            .as_ref()
                            .map(|pixels| Thumbnail {
                                width: pixels.width(),
                                height: pixels.height(),
                                rgba: pixels.as_bytes().to_vec(),
                            });
                        let batch = self.libraries[self.library].play_song(row, art)?;
                        return Ok(Some(Choice::Network(batch)));
                    }
                    Item::Unsupported => return Err("Unsupported audio format"),
                }
            }
            Action::Add(-1) if self.window.get_can_add() => {
                // Retire any outstanding cover reads before starting the full query.
                if let Some(job) = &self.job {
                    job.cancel.store(true, Ordering::Release);
                }
                self.page = NEXT_PAGE.fetch_add(1, Ordering::Relaxed);
                self.pending = !self.window.get_importing();
                self.window.set_importing(self.pending);
                self.window.set_busy(self.pending);
                self.window.set_error("".into());
                self.window.set_notice(
                    if self.pending {
                        "Collecting songs…"
                    } else {
                        "Import cancelled"
                    }
                    .into(),
                );
            }
            Action::Add(index) if !self.window.get_busy() => {
                let Some(Item::Song(name)) = self.rows.get(index as usize).map(|row| &row.item)
                else {
                    return Ok(None);
                };
                let batch = self.libraries[self.library].file(name)?;
                return Ok(Some(Choice::Network(batch)));
            }
            Action::Reload => self.load(),
            Action::ShowLibrary if !self.window.get_importing() => {
                return Ok(Some(Choice::Library));
            }
            Action::Disconnect => {
                self.return_to_login = true;
                self.close();
            }
            _ => {}
        }
        Ok(None)
    }
}

impl Drop for Browser {
    /// Normal polling drains the worker. Exceptional teardown also cancels it.
    fn drop(&mut self) {
        self.close();
        if let Some(job) = self.job.take() {
            let _ = job.handle.join();
        }
    }
}

/// Render plain service metadata without exposing internal references.
fn display_row(row: &Row) -> ServiceRow {
    let kind = match &row.item {
        Item::Collection(Query::Artist(_)) => "Artist",
        Item::Collection(Query::Playlist(_)) => "Playlist",
        Item::Collection(_) => "Album",
        Item::Unsupported => "Unavailable",
        Item::Song(_) => "",
    };
    let detail = if row.detail.is_empty() || matches!(row.item, Item::Unsupported) {
        kind
    } else {
        &row.detail
    };
    let duration = if row.seconds > 0 {
        format!("{}:{:02}", row.seconds / 60, row.seconds % 60)
    } else {
        String::new()
    };
    ServiceRow {
        title: row.title.as_str().into(),
        detail: detail.into(),
        duration: duration.into(),
        playable: matches!(row.item, Item::Song(_)),
        collection: matches!(row.item, Item::Collection(_)),
        ..Default::default()
    }
}

/// Decode bounded PNGs off the UI thread. Malformed images keep the fallback icon.
fn thumbnail(data: &[u8]) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(data));
    decoder.set_limits(png::Limits {
        bytes: 2 * 1024 * 1024,
    });
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let (width, height) = reader.info().size();
    if !(1..=160).contains(&width)
        || !(1..=160).contains(&height)
        || reader.info().animation_control.is_some()
    {
        return None;
    }
    let mut buffer = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut buffer).ok()?;
    let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
    let channels = frame.color_type.samples();
    for (pixel, source) in pixels
        .make_mut_bytes()
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(buffer.chunks_exact(channels))
    {
        let rgba = match source {
            [gray] => [*gray, *gray, *gray, 255],
            [gray, a] => [*gray, *gray, *gray, *a],
            [r, g, b] => [*r, *g, *b, 255],
            [r, g, b, a] => [*r, *g, *b, *a],
            _ => return None,
        };
        pixel.copy_from_slice(&rgba);
    }
    Some(pixels)
}

/// Slint callbacks hold only a single pending intent, never a strong window reference.
fn connect(window: &MusicService) -> Rc<RefCell<Option<Action>>> {
    let action = Rc::new(RefCell::new(None));
    let next = action.clone();
    window
        .on_import_choice(move |choice| *next.borrow_mut() = Some(Action::ImportDecision(choice)));
    let next = action.clone();
    window.on_show_library(move || *next.borrow_mut() = Some(Action::ShowLibrary));
    let next = action.clone();
    window.on_navigate(move |index| *next.borrow_mut() = Some(Action::Section(index)));
    let next = action.clone();
    window.on_switch_library(move |index| *next.borrow_mut() = Some(Action::Library(index)));
    let next = action.clone();
    window.on_search(move |term| *next.borrow_mut() = Some(Action::Search(term.into())));
    let next = action.clone();
    window.on_back(move || *next.borrow_mut() = Some(Action::Back));
    let next = action.clone();
    window.on_reload(move || *next.borrow_mut() = Some(Action::Reload));
    let next = action.clone();
    window.on_page(move |direction| *next.borrow_mut() = Some(Action::Page(direction)));
    let next = action.clone();
    window.on_activate(move |index| *next.borrow_mut() = Some(Action::Activate(index)));
    let next = action.clone();
    window.on_add(move |index| *next.borrow_mut() = Some(Action::Add(index)));
    let next = action.clone();
    window.on_disconnect(move || *next.borrow_mut() = Some(Action::Disconnect));
    action
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::picker::music::{Dialog, Explorer, connect as connect_picker};
    use crate::ui_tests::click;
    use std::io::Read;
    use std::time::{Duration, Instant};

    /// Poll the production chooser and library until the entire page including art is settled.
    fn ready(explorer: &Explorer) -> MusicService {
        let start = Instant::now();
        loop {
            assert!(
                start.elapsed() < Duration::from_secs(8),
                "service request timed out"
            );
            assert!(explorer.poll().is_none());
            assert!(explorer.window.get_error().is_empty());
            if let Some(browser) = explorer.dialog.borrow().service.as_ref()
                && browser.job.is_none()
                && !browser.pending
            {
                assert!(browser.window.get_error().is_empty());
                assert!(browser.window.window().is_visible());
                assert!(!explorer.window.window().is_visible());
                return browser.window.clone_strong();
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Only a complete, validated result may leave the service worker.
    fn imported(explorer: &Explorer, expected: usize) {
        let start = Instant::now();
        loop {
            assert!(start.elapsed() < Duration::from_secs(8));
            if let Some((Choice::Network(batch), false)) = explorer.poll() {
                assert_eq!(batch.song_count(), expected);
                return;
            }
            let page = explorer.service_page().unwrap();
            assert!(page.busy && !page.failed);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The private API fixture rejects filesystem listings and unexpected requests.
    #[test]
    #[ignore = "run tools/check_jellyfin.py"]
    fn api_journey() {
        let (port, password): (u16, String) =
            serde_json::from_reader(std::io::stdin().take(512)).unwrap();
        i_slint_backend_testing::init_no_event_loop();
        let window = crate::MusicPicker::new().unwrap();
        let dialog = Rc::new(RefCell::new(Dialog::default()));
        connect_picker(&window, &dialog);
        window.show().unwrap();
        click(&window, "Jellyfin");
        window.set_account("listener".into());
        window.set_password(password.into());
        window.set_path(format!("jellyfin+http://127.0.0.1:{port}").into());
        window.invoke_browse(window.get_path());
        let explorer = Explorer {
            window,
            dialog,
            append: false,
        };
        let service = ready(&explorer);
        assert!(service.get_grid());
        assert!(explorer.service_active());
        click(&service, "Library");
        assert!(matches!(explorer.poll(), Some((Choice::Library, false))));
        assert_eq!(service.get_libraries().row_count(), 1);
        assert!(service.get_entries().row_data(0).unwrap().covered);
        click(&service, "Add to Library");
        imported(&explorer, 1030);
        let album_page = explorer.service_page().unwrap();
        assert_eq!(album_page.rows[0].title, "Record");
        explorer.browse(album_page.page, resolibre_link::Browse::Section(0));
        ready(&explorer);
        let artists = explorer.service_page().unwrap();
        explorer.browse(album_page.page, resolibre_link::Browse::Activate(0));
        assert!(explorer.poll().is_none());
        assert_eq!(explorer.service_page().unwrap().page, artists.page);
        explorer.browse(artists.page, resolibre_link::Browse::Activate(0));
        ready(&explorer);
        click(&service, "Add to Library");
        imported(&explorer, 2);
        click(&service, "Record");
        ready(&explorer);
        assert_eq!(service.get_entries().row_data(0).unwrap().duration, "3:07");
        click(&service, "Add to Library");
        imported(&explorer, 2);
        let explorer = crate::presentation::Controller::test_service_decision(explorer, &service);
        let songs = explorer.service_page().unwrap();
        assert!(songs.rows[0].playable);
        explorer.browse(songs.page, resolibre_link::Browse::Activate(0));
        let Some((Choice::Network(play), false)) = explorer.poll() else {
            panic!("Play should select a song");
        };
        assert!(play.starts_playback());
        assert_eq!(play.song_count(), 1);
        assert!(!explorer.finished());
        click(&service, "Back");
        ready(&explorer);
        assert!(service.get_grid());
        click(&service, "Playlists");
        ready(&explorer);
        click(&service, "Repeated");
        ready(&explorer);
        assert_eq!(service.get_entries().row_count(), 2);
        click(&service, "Add to Library");
        imported(&explorer, 1);
        click(&service, "Songs");
        ready(&explorer);
        let explorer = crate::presentation::Controller::test_hidden_catalog(explorer, &service);
        ready(&explorer);
        assert_eq!(service.get_offset(), 12);
        explorer.browse(
            explorer.service_page().unwrap().page,
            resolibre_link::Browse::Add,
        );
        imported(&explorer, 103);
        click(&service, "Previous");
        ready(&explorer);
        assert_eq!(service.get_offset(), 0);
        for section in ["Favorites", "Recently Added"] {
            click(&service, section);
            ready(&explorer);
        }
        service.invoke_search("A & B/音楽".into());
        ready(&explorer);
        assert_eq!(service.get_entries().row_data(0).unwrap().title, "A/B");
        click(&service, "Add to Library");
        imported(&explorer, 2);
        service.invoke_add(-1);
        assert!(explorer.poll().is_none() && service.get_importing());
        click(&service, "Cancel");
        ready(&explorer);
        assert!(!service.get_importing());
        service.invoke_search("changed".into());
        ready(&explorer);
        service.invoke_add(-1);
        let start = Instant::now();
        loop {
            assert!(explorer.poll().is_none());
            if !service.get_busy() {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(8));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(service.get_error().contains("Results changed"));
        service.invoke_disconnect();
        explorer.poll();
        assert!(explorer.window.window().is_visible());
        explorer.window.invoke_cancel();
        assert!(explorer.finished());
    }

    /// Absent, oversized or malformed covers leave the music rows usable.
    #[test]
    fn rejects_invalid_thumbnails() {
        assert!(thumbnail(b"invalid").is_none());
        assert!(thumbnail(include_bytes!("../../../ui/assets/resolibre.png")).is_none());
    }
}
