//! Optional Linux integration. All bus calls and image work run outside Slint.
use super::*;
use futures_lite::future;
use ksni::TrayMethods;
pub(super) mod mpris;

pub(super) struct Native(Option<std::thread::JoinHandle<()>>);

impl Native {
    /// Missing session bus or notification area never prevents playback.
    pub(super) fn start(
        window: &PlayerWindow,
        actions: Sender<Action>,
        frames: Receiver<Frame>,
        ready: Arc<AtomicBool>,
    ) -> Self {
        use slint::ComponentHandle;
        let app_id = window.global::<crate::Branding>().get_app_id().to_string();
        let task = std::thread::Builder::new()
            .name("media-bus".into())
            .spawn(move || {
                async_io::block_on(run(actions, frames, ready.clone(), app_id));
                ready.store(false, Ordering::Release);
            });
        if task.is_err() {
            eprintln!("warn: cannot start system media worker");
        }
        Self(task.ok())
    }

    /// If the worker exits unexpectedly the UI must never stay hidden.
    pub(super) fn refresh(&self, _: &Frame, ready: &AtomicBool) {
        if self
            .0
            .as_ref()
            .is_none_or(std::thread::JoinHandle::is_finished)
        {
            ready.store(false, Ordering::Release);
        }
    }
}

impl Drop for Native {
    /// Bus operations are time limited and the frame sender has already closed.
    fn drop(&mut self) {
        if let Some(task) = self.0.take()
            && task.join().is_err()
        {
            eprintln!("warn: system media worker stopped unexpectedly");
        }
    }
}

/// Keeps shutdown bounded even if a desktop service stops answering.
async fn bounded<T>(work: impl Future<Output = T>) -> Option<T> {
    future::race(async { Some(work.await) }, async {
        async_io::Timer::after(Duration::from_secs(2)).await;
        None
    })
    .await
}

/// Registers independent adapters and coalesces updates when a desktop client is slow.
pub(super) async fn run(
    actions: Sender<Action>,
    frames: Receiver<Frame>,
    ready: Arc<AtomicBool>,
    app_id: String,
) {
    let logo = tray_logo().map(|mut data| {
        for pixel in data.as_chunks_mut::<4>().0 {
            pixel.rotate_right(1);
        }
        ksni::Icon {
            width: 32,
            height: 32,
            data,
        }
    });
    let item = Tray {
        logo,
        actions: actions.clone(),
        ready: ready.clone(),
        label: "ReSolibre".into(),
        playing: false,
    };
    let (connection, handle) = future::zip(
        bounded(mpris::connect(actions, app_id)),
        bounded(item.spawn()),
    )
    .await;
    let mut bus = connection.and_then(Result::ok);
    if bus.is_none() {
        eprintln!("warn: media session unavailable");
    }
    let mut tray = handle.and_then(Result::ok);
    ready.store(tray.is_some(), Ordering::Release);
    if tray.is_none() && bus.is_none() {
        return;
    }
    let mut last = Instant::now();
    let mut menu = None;
    loop {
        let frame = future::race(async { Some(frames.recv().await) }, async {
            async_io::Timer::after(Duration::from_secs(2)).await;
            None
        })
        .await;
        if tray.as_ref().is_some_and(ksni::Handle::is_closed)
            || bus.as_ref().is_some_and(zbus::Connection::is_closed)
        {
            ready.store(false, Ordering::Release);
            tray = None;
        }
        let Some(frame) = frame else {
            continue;
        };
        let Ok(frame) = frame else {
            break;
        };
        let title = frame.title().to_string();
        let playing = frame.playing;
        if let Some(connection) = &bus {
            if !matches!(
                bounded(mpris::publish(connection, frame, last.elapsed())).await,
                Some(Ok(()))
            ) {
                eprintln!("warn: media session disconnected");
                bus = None;
            }
            last = Instant::now();
        }
        if let Some(handle) = &tray
            && menu.as_ref() != Some(&(title.clone(), playing))
        {
            menu = Some((title.clone(), playing));
            if bounded(handle.update(move |item| {
                item.label = title;
                item.playing = playing;
            }))
            .await
            .flatten()
            .is_none()
            {
                ready.store(false, Ordering::Release);
                tray = None;
            }
        }
    }
    if let Some(handle) = tray {
        let _ = bounded(handle.shutdown()).await;
    }
    if let Some(bus) = bus {
        let _ = bounded(bus.close()).await;
    }
}

struct Tray {
    logo: Option<ksni::Icon>,
    actions: Sender<Action>,
    ready: Arc<AtomicBool>,
    label: String,
    playing: bool,
}

impl ksni::Tray for Tray {
    /// Stable identity for host preferences.
    fn id(&self) -> String {
        "ReSolibre".into()
    }
    /// The host expects network-order ARGB pixels.
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        self.logo.iter().cloned().collect()
    }
    /// Fall back to the desktop audio-player glyph if the bundled image is unavailable.
    fn icon_name(&self) -> String {
        if self.logo.is_some() {
            String::new()
        } else {
            "multimedia-player".into()
        }
    }
    /// Exposes only the privacy-filtered title.
    fn title(&self) -> String {
        self.label.clone()
    }
    /// Restores the hidden player on a primary click.
    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.actions.try_send(Action::ToggleWindow);
    }
    /// If the host disappears, restore the player at the next UI tick.
    fn watcher_offline(&self, _: ksni::OfflineReason) -> bool {
        self.ready.store(false, Ordering::Release);
        true
    }
    /// Re-enable hiding when the host returns.
    fn watcher_online(&self) {
        self.ready.store(true, Ordering::Release);
    }
    /// Menu items enqueue the same transport actions as native controls.
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::StandardItem;
        let mut items = vec![
            StandardItem {
                label: self.label.clone(),
                enabled: false,
                ..Default::default()
            }
            .into(),
        ];
        for (label, action) in tray_actions(self.playing) {
            items.push(
                StandardItem {
                    label: label.into(),
                    activate: Box::new(move |item: &mut Self| {
                        let _ = item.actions.try_send(action);
                    }),
                    ..Default::default()
                }
                .into(),
            );
        }
        items
    }
}
