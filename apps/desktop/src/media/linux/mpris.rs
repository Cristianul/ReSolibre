//! Session bus only. No OpenUri, file access, global key grabs or external playlist editing.
use super::*;
use std::collections::HashMap;
use zbus::{
    fdo,
    object_server::SignalEmitter,
    zvariant::{ObjectPath, Value},
};

pub(super) const PATH: &str = "/org/mpris/MediaPlayer2";
struct Root(Sender<Action>, String);

/// Reject overload synchronously rather than blocking a bus executor on the UI.
fn send(sender: &Sender<Action>, action: Action) -> fdo::Result<()> {
    sender
        .try_send(action)
        .map_err(|_| fdo::Error::LimitsExceeded("Player unavailable or busy".into()))
}

#[zbus::interface(name = "org.mpris.MediaPlayer2")]
impl Root {
    /// Activates the existing instance, including when hidden in the tray.
    fn raise(&self) -> fdo::Result<()> {
        send(&self.0, Action::Show)
    }
    /// Remote termination is deliberately unavailable.
    fn quit(&self) -> fdo::Result<()> {
        Err(fdo::Error::NotSupported("Use Exit in the player".into()))
    }
    /// Advertises local-only shutdown.
    #[zbus(property)]
    fn can_quit(&self) -> bool {
        false
    }
    /// The main surface can always be restored.
    #[zbus(property)]
    fn can_raise(&self) -> bool {
        true
    }
    /// Only the current track is published.
    #[zbus(property)]
    fn has_track_list(&self) -> bool {
        false
    }
    /// Names the player in desktop controls.
    #[zbus(property)]
    fn identity(&self) -> &str {
        "ReSolibre"
    }
    /// Match the window identity so desktop shells can associate the taskbar item.
    #[zbus(property)]
    fn desktop_entry(&self) -> &str {
        &self.1
    }
    /// Rejects external file and network URIs.
    #[zbus(property)]
    fn supported_uri_schemes(&self) -> Vec<String> {
        vec![]
    }
    /// No remote import formats are accepted.
    #[zbus(property)]
    fn supported_mime_types(&self) -> Vec<String> {
        vec![]
    }
}

struct Player {
    actions: Sender<Action>,
    frame: Frame,
    image: Option<(tempfile::NamedTempFile, String)>,
}

/// Track paths contain only opaque session counters, never media paths.
fn path(track: Track) -> String {
    format!("/org/resolibre/track/g{}_i{}", track.generation, track.id)
}

/// Keeps one private image alive until replacement, revocation or exit.
fn image(cover: &Cover) -> Option<(tempfile::NamedTempFile, String)> {
    use std::io::Write;
    let bytes = artwork(cover)?;
    let mut file = tempfile::Builder::new().suffix(".png").tempfile().ok()?;
    file.write_all(&bytes).ok()?;
    let uri = url::Url::from_file_path(file.path()).ok()?;
    Some((file, uri.to_string()))
}

#[zbus::interface(name = "org.mpris.MediaPlayer2.Player", spawn = false)]
impl Player {
    /// Requests the same navigation as the Next button.
    fn next(&self) -> fdo::Result<()> {
        send(&self.actions, Action::Next)
    }
    /// Retains restart-then-previous behavior.
    fn previous(&self) -> fdo::Result<()> {
        send(&self.actions, Action::Previous)
    }
    /// Pauses only if playing.
    fn pause(&self) -> fdo::Result<()> {
        send(&self.actions, Action::Pause)
    }
    /// Toggles using worker-owned state.
    fn play_pause(&self) -> fdo::Result<()> {
        send(&self.actions, Action::Toggle)
    }
    /// Stops without deleting the queue.
    fn stop(&self) -> fdo::Result<()> {
        send(&self.actions, Action::Stop)
    }
    /// Starts or resumes without toggling an active player.
    fn play(&self) -> fdo::Result<()> {
        send(&self.actions, Action::Play)
    }
    /// Resolves offsets in the audio worker.
    fn seek(&self, offset: i64) -> fdo::Result<()> {
        if let Some(track) = self.frame.track.filter(|_| self.frame.seekable) {
            send(&self.actions, Action::Seek(track, offset, true))?;
        }
        Ok(())
    }
    /// Ignores stale IDs and invalid positions per MPRIS.
    fn set_position(&self, track_id: ObjectPath<'_>, position: i64) -> fdo::Result<()> {
        if let Some(track) = self.frame.track
            && self.frame.seekable
            && track_id.as_str() == path(track)
            && (0..=self.frame.duration).contains(&position)
        {
            send(&self.actions, Action::Seek(track, position, false))?;
        }
        Ok(())
    }
    /// Rejects arbitrary source access even from same-session callers.
    fn open_uri(&self, _uri: &str) -> fdo::Result<()> {
        Err(fdo::Error::NotSupported("Remote import disabled".into()))
    }
    /// Exposes the last confirmed playback state.
    #[zbus(property)]
    fn playback_status(&self) -> &str {
        if self.frame.playing {
            "Playing"
        } else if self.frame.paused {
            "Paused"
        } else {
            "Stopped"
        }
    }
    /// Translates queue repeat policy.
    #[zbus(property)]
    fn loop_status(&self) -> &str {
        match self.frame.repeat {
            RepeatMode::Off => "None",
            RepeatMode::One => "Track",
            RepeatMode::All => "Playlist",
        }
    }
    /// Accepts only defined MPRIS modes.
    #[zbus(property)]
    fn set_loop_status(&mut self, mode: &str) -> fdo::Result<()> {
        let mode = match mode {
            "None" => RepeatMode::Off,
            "Track" => RepeatMode::One,
            "Playlist" => RepeatMode::All,
            _ => return Err(fdo::Error::InvalidArgs("Invalid loop mode".into())),
        };
        send(&self.actions, Action::Repeat(mode))
    }
    /// Playback speed is fixed for external clients.
    #[zbus(property)]
    fn rate(&self) -> f64 {
        1.0
    }
    /// Rejects unsupported rates without changing playback.
    #[zbus(property)]
    fn set_rate(&mut self, value: f64) -> fdo::Result<()> {
        if value == 1.0 {
            Ok(())
        } else {
            Err(fdo::Error::NotSupported("Fixed rate".into()))
        }
    }
    /// Reports the fixed lower bound.
    #[zbus(property)]
    fn minimum_rate(&self) -> f64 {
        1.0
    }
    /// Reports the fixed upper bound.
    #[zbus(property)]
    fn maximum_rate(&self) -> f64 {
        1.0
    }
    /// Reports confirmed queue order.
    #[zbus(property)]
    fn shuffle(&self) -> bool {
        self.frame.shuffle
    }
    /// Sets an absolute value even under repeated delivery.
    #[zbus(property)]
    fn set_shuffle(&mut self, enabled: bool) -> fdo::Result<()> {
        send(&self.actions, Action::Shuffle(enabled))
    }
    /// Exposes only explicitly allowed tags, artwork and timeline.
    #[zbus(property)]
    fn metadata(&self) -> HashMap<String, Value<'_>> {
        let mut values = HashMap::new();
        let Some(track) = self.frame.track else {
            return values;
        };
        if let Ok(id) = ObjectPath::try_from(path(track)) {
            values.insert("mpris:trackid".into(), Value::from(id));
        }
        if self.frame.duration > 0 {
            values.insert("mpris:length".into(), self.frame.duration.into());
        }
        if let Some(tags) = &self.frame.tags {
            values.insert("xesam:title".into(), self.frame.title().into());
            if !tags.artist.is_empty() {
                values.insert("xesam:artist".into(), vec![tags.artist.as_str()].into());
            }
            if !tags.album.is_empty() {
                values.insert("xesam:album".into(), tags.album.as_str().into());
            }
            if let Some((_, uri)) = &self.image {
                values.insert("mpris:artUrl".into(), uri.as_str().into());
            }
        }
        values
    }
    /// App volume, independent of the system mixer.
    #[zbus(property)]
    fn volume(&self) -> f64 {
        self.frame.volume
    }
    /// Clips to the player range and rejects non-finite inputs.
    #[zbus(property)]
    fn set_volume(&mut self, value: f64) -> fdo::Result<()> {
        if !value.is_finite() {
            return Err(fdo::Error::InvalidArgs("Invalid volume".into()));
        }
        send(&self.actions, Action::Volume(value.clamp(0.0, 1.0)))
    }
    /// Position is queried, never broadcast on every clock tick.
    #[zbus(property(emits_changed_signal = "false"))]
    fn position(&self) -> i64 {
        self.frame.position
    }
    /// Whether Next currently has a target.
    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        self.frame.next
    }
    /// Whether Previous can restart or navigate.
    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        self.frame.previous
    }
    /// Whether playback has an available queue.
    #[zbus(property)]
    fn can_play(&self) -> bool {
        self.frame.playable
    }
    /// Whether the active track supports pause.
    #[zbus(property)]
    fn can_pause(&self) -> bool {
        self.frame.playing || self.frame.paused
    }
    /// Whether a bounded timeline is available.
    #[zbus(property)]
    fn can_seek(&self) -> bool {
        self.frame.seekable
    }
    /// Session controls are supported.
    #[zbus(property)]
    fn can_control(&self) -> bool {
        true
    }
    /// Signals a confirmed clock discontinuity.
    #[zbus(signal)]
    async fn seeked(emitter: &SignalEmitter<'_>, position: i64) -> zbus::Result<()>;
}

/// Registers one non-replacing bus name per process.
pub(in crate::media) async fn connect(
    actions: Sender<Action>,
    app_id: String,
) -> zbus::Result<zbus::Connection> {
    let player = Player {
        actions: actions.clone(),
        frame: Frame::default(),
        image: None,
    };
    let connection = zbus::connection::Builder::session()?
        .method_timeout(Duration::from_secs(2))
        .serve_at(PATH, Root(actions, app_id))?
        .serve_at(PATH, player)?
        .build()
        .await?;
    let name = format!(
        "org.mpris.MediaPlayer2.ReSolibre.instance{}",
        std::process::id()
    );
    connection
        .request_name_with_flags(name, fdo::RequestNameFlags::DoNotQueue.into())
        .await?;
    Ok(connection)
}

/// Emits changes only after replacing the authoritative view, without queueing old frames.
pub(super) async fn publish(
    connection: &zbus::Connection,
    frame: Frame,
    elapsed: Duration,
) -> zbus::Result<()> {
    let interface = connection
        .object_server()
        .interface::<_, Player>(PATH)
        .await?;
    let emitter = interface.signal_emitter();
    let mut player = interface.get_mut().await;
    let old = std::mem::replace(&mut player.frame, frame);
    let new = &player.frame;
    if !old.same_cover(new) {
        player.image = new.cover.as_deref().and_then(image);
    }
    let new = &player.frame;
    if !old.same_item(new) {
        player.metadata_changed(emitter).await?;
    }
    if old.playing != new.playing || old.paused != new.paused {
        player.playback_status_changed(emitter).await?;
        player.can_pause_changed(emitter).await?;
    }
    if old.previous != new.previous {
        player.can_go_previous_changed(emitter).await?;
    }
    if old.next != new.next {
        player.can_go_next_changed(emitter).await?;
    }
    if old.playable != new.playable {
        player.can_play_changed(emitter).await?;
    }
    if old.seekable != new.seekable {
        player.can_seek_changed(emitter).await?;
    }
    if old.volume != new.volume {
        player.volume_changed(emitter).await?;
    }
    if old.shuffle != new.shuffle {
        player.shuffle_changed(emitter).await?;
    }
    if old.repeat != new.repeat {
        player.loop_status_changed(emitter).await?;
    }
    let expected = old.position
        + if old.playing {
            micros(Some(elapsed.as_secs_f64()))
        } else {
            0
        };
    if old.track == new.track && new.seekable && expected.abs_diff(new.position) > 150_000 {
        Player::seeked(emitter, new.position).await?;
    }
    Ok(())
}
