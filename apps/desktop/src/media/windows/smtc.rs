//! Windows media session for the player's HWND, independent of the decoding engine.
use super::*;
use ::windows::Foundation::{TimeSpan, TypedEventHandler};
use ::windows::Media::{
    MediaPlaybackAutoRepeatMode as Repeat, MediaPlaybackStatus as Status, MediaPlaybackType,
    SystemMediaTransportControls as Controls, SystemMediaTransportControlsButton as Button,
    SystemMediaTransportControlsTimelineProperties as Timeline,
};
use ::windows::Storage::Streams::{
    DataWriter, InMemoryRandomAccessStream, RandomAccessStreamReference,
};
use ::windows::Win32::System::WinRT::*;
use ::windows::core::{Result, factory};
use std::sync::Mutex;

/// Balances successful WinRT initialization on the dedicated MTA thread.
struct Apartment;
impl Drop for Apartment {
    /// All COM objects on this thread are released before the apartment.
    fn drop(&mut self) {
        // SAFETY: created only after successful RoInitialize on this worker.
        unsafe {
            RoUninitialize();
        }
    }
}

/// Keeps optional event registrations individually removable after partial initialization.
struct Session {
    controls: Controls,
    buttons: Option<i64>,
    seek: Option<i64>,
    shuffle: Option<i64>,
    repeat: Option<i64>,
    current: Arc<Mutex<Option<Track>>>,
    thumbnail: Option<RandomAccessStreamReference>,
}

impl Drop for Session {
    /// Disable input and release OS metadata even if publishing failed midway.
    fn drop(&mut self) {
        let c = &self.controls;
        let _ = c.SetIsEnabled(false);
        if let Some(t) = self.buttons {
            let _ = c.RemoveButtonPressed(t);
        }
        if let Some(t) = self.seek {
            let _ = c.RemovePlaybackPositionChangeRequested(t);
        }
        if let Some(t) = self.shuffle {
            let _ = c.RemoveShuffleEnabledChangeRequested(t);
        }
        if let Some(t) = self.repeat {
            let _ = c.RemoveAutoRepeatModeChangeRequested(t);
        }
        if let Ok(display) = c.DisplayUpdater() {
            let _ = display.ClearAll();
            let _ = display.Update();
        }
    }
}

/// Filters unsupported hardware buttons before dispatch.
fn button_action(button: Button) -> Option<Action> {
    match button {
        Button::Play => Some(Action::Play),
        Button::Pause => Some(Action::Pause),
        Button::Stop => Some(Action::Stop),
        Button::Previous => Some(Action::Previous),
        Button::Next => Some(Action::Next),
        _ => None,
    }
}

impl Session {
    /// Binds the Win32 owner to the system transport without installing keyboard hooks.
    fn connect(handle: isize, actions: Sender<Action>) -> Result<Self> {
        let interop = factory::<Controls, ISystemMediaTransportControlsInterop>()?;
        // SAFETY: the player owns this HWND until the worker has been joined.
        let controls = unsafe { interop.GetForWindow::<Controls>(HWND(handle as _))? };
        let mut session = Self {
            controls,
            buttons: None,
            seek: None,
            shuffle: None,
            repeat: None,
            current: Arc::default(),
            thumbnail: None,
        };
        let c = &session.controls;
        let send = actions.clone();
        session.buttons = Some(c.ButtonPressed(&TypedEventHandler::<
            Controls,
            ::windows::Media::SystemMediaTransportControlsButtonPressedEventArgs,
        >::new(move |_, args| {
            if let Some(action) = button_action(args.ok()?.Button()?) {
                let _ = send.try_send(action);
            }
            Ok(())
        }))?);
        let current = session.current.clone();
        let send = actions.clone();
        session.seek =
            Some(c.PlaybackPositionChangeRequested(&TypedEventHandler::<
                Controls,
                ::windows::Media::PlaybackPositionChangeRequestedEventArgs,
            >::new(move |_, args| {
                let ticks = args.ok()?.RequestedPlaybackPosition()?.Duration;
                if ticks >= 0
                    && let Ok(track) = current.lock()
                    && let Some(track) = *track
                {
                    let _ = send.try_send(Action::Seek(track, ticks / 10, false));
                }
                Ok(())
            }))?);
        let send = actions.clone();
        session.shuffle =
            Some(c.ShuffleEnabledChangeRequested(&TypedEventHandler::<
                Controls,
                ::windows::Media::ShuffleEnabledChangeRequestedEventArgs,
            >::new(move |_, args| {
                let _ = send.try_send(Action::Shuffle(args.ok()?.RequestedShuffleEnabled()?));
                Ok(())
            }))?);
        session.repeat =
            Some(c.AutoRepeatModeChangeRequested(&TypedEventHandler::<
                Controls,
                ::windows::Media::AutoRepeatModeChangeRequestedEventArgs,
            >::new(move |_, args| {
                let mode = match args.ok()?.RequestedAutoRepeatMode()? {
                    Repeat::None => RepeatMode::Off,
                    Repeat::List => RepeatMode::All,
                    Repeat::Track => RepeatMode::One,
                    _ => return Ok(()),
                };
                let _ = actions.try_send(Action::Repeat(mode));
                Ok(())
            }))?);
        Ok(session)
    }

    /// Clear old fields first, including cover art when privacy changes.
    fn metadata(&mut self, frame: &Frame, old: &Frame) -> Result<()> {
        let display = self.controls.DisplayUpdater()?;
        display.ClearAll()?;
        if !frame.same_cover(old) {
            self.thumbnail = frame
                .cover
                .as_deref()
                .and_then(artwork)
                .and_then(|bytes| thumbnail(&bytes).ok());
        }
        if frame.track.is_some() {
            display.SetType(MediaPlaybackType::Music)?;
            let music = display.MusicProperties()?;
            music.SetTitle(&frame.title().into())?;
            if let Some(tags) = &frame.tags {
                music.SetArtist(&tags.artist.as_str().into())?;
                music.SetAlbumTitle(&tags.album.as_str().into())?;
            }
            if let Some(image) = &self.thumbnail {
                display.SetThumbnail(image)?;
            }
        }
        display.Update()
    }

    /// Enables only supported controls and publishes confirmed state.
    fn publish(&mut self, frame: &Frame, old: &Frame, first: bool) -> Result<()> {
        if let Ok(mut track) = self.current.lock() {
            *track = frame.track.filter(|_| frame.seekable);
        }
        if first || !frame.same_item(old) {
            self.metadata(frame, old)?;
        }
        let c = &self.controls;
        if first || !frame.same_controls(old) {
            c.SetIsEnabled(frame.playable)?;
            c.SetIsPlayEnabled(frame.playable)?;
            c.SetIsPauseEnabled(frame.playing || frame.paused)?;
            c.SetIsStopEnabled(frame.playing || frame.paused)?;
            c.SetIsNextEnabled(frame.next)?;
            c.SetIsPreviousEnabled(frame.previous)?;
            c.SetShuffleEnabled(frame.shuffle)?;
            c.SetAutoRepeatMode(match frame.repeat {
                RepeatMode::Off => Repeat::None,
                RepeatMode::All => Repeat::List,
                RepeatMode::One => Repeat::Track,
            })?;
            c.SetPlaybackStatus(if frame.playing {
                Status::Playing
            } else if frame.paused {
                Status::Paused
            } else {
                Status::Stopped
            })?;
        }
        let timeline = Timeline::new()?;
        timeline.SetStartTime(TimeSpan::default())?;
        timeline.SetMinSeekTime(TimeSpan::default())?;
        timeline.SetEndTime(TimeSpan {
            Duration: frame.duration * 10,
        })?;
        timeline.SetMaxSeekTime(TimeSpan {
            Duration: if frame.seekable {
                frame.duration * 10
            } else {
                0
            },
        })?;
        timeline.SetPosition(TimeSpan {
            Duration: frame.position * 10,
        })?;
        c.UpdateTimelineProperties(&timeline)
    }
}

/// Supplies an in-memory PNG, never a path or a network URI.
fn thumbnail(bytes: &[u8]) -> Result<RandomAccessStreamReference> {
    let stream = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::CreateDataWriter(&stream.GetOutputStreamAt(0)?)?;
    writer.WriteBytes(bytes)?;
    writer.StoreAsync()?.join()?;
    writer.DetachStream()?;
    stream.Seek(0)?;
    RandomAccessStreamReference::CreateFromStream(&stream)
}

/// Owns the media session until the bridge closes its latest-frame mailbox.
pub(super) fn run(handle: isize, actions: Sender<Action>, frames: Receiver<Frame>) -> Result<()> {
    // SAFETY: this new thread has no existing apartment and balances initialization below.
    unsafe {
        RoInitialize(RO_INIT_MULTITHREADED)?;
    }
    let _apartment = Apartment;
    let mut session = Session::connect(handle, actions)?;
    let mut old = Frame::default();
    let mut first = true;
    while let Ok(frame) = frames.recv_blocking() {
        session.publish(&frame, &old, first)?;
        old = frame;
        first = false;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Hardware requests are absolute and unsupported commands cannot alter the transport.
    #[test]
    fn hardware_buttons() {
        assert_eq!(button_action(Button::Play), Some(Action::Play));
        assert_eq!(button_action(Button::Pause), Some(Action::Pause));
        assert_eq!(button_action(Button::Record), None);
    }
}
