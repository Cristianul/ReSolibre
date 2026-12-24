//! Bidirectional typed intents, never paths, arbitrary IDs or destructive edits.
use resolibre_audio::session::{Command, Snapshot};
use resolibre_core::{
    equalizer::EqAction, playback_edges::EdgeAction, queue::QueueAction, session::Volume,
};
use resolibre_link::{Action, State};
/// Resolve against the confirmed snapshot. No remote file access or picker operations.
pub(super) fn command(s: &Snapshot, action: Action) -> Option<Command> {
    Some(match action {
        Action::Service { .. } => return None,
        Action::Play(on) => Command::SetPlaying(on),
        Action::Previous => Command::Previous,
        Action::Stop => Command::Stop,
        Action::Shuffle => Command::Queue(QueueAction::ToggleShuffle),
        Action::Repeat => Command::Queue(QueueAction::CycleRepeat),
        Action::Trim => Command::Edges(EdgeAction::ToggleTrim),
        Action::Fade => Command::Edges(EdgeAction::CycleFade),
        Action::Mix => Command::SetMix(!s.mix_enabled),
        Action::Next => Command::Next,
        Action::Seek(seconds) => Command::MediaSeek {
            generation: s.generation,
            id: s.media_track_id()?,
            seconds: seconds as f64,
            relative: false,
        },
        Action::Volume(percent) => Command::Volume(Volume::from_percent(percent as f64)?),
        Action::Select(index) => {
            Command::Queue(QueueAction::Select(s.tracks.get(index as usize)?.id))
        }
        Action::Band { index, db } => Command::Equalizer(EqAction::Band { index, db }),
        Action::Enabled(on) => Command::Equalizer(EqAction::Enabled(on)),
        Action::Preamp(db) => Command::Equalizer(EqAction::Preamp(db)),
    })
}

/// Reject unsupported local gestures rather than falling through to the local player.
pub(super) fn action(peer: &State, command: Command) -> Option<Action> {
    Some(match command {
        Command::TogglePause => Action::Play(!peer.playing),
        Command::SetPlaying(value) => Action::Play(value),
        Command::Stop => Action::Stop,
        Command::Next => Action::Next,
        Command::Previous => Action::Previous,
        Command::Volume(v) | Command::GlideVolume(v) => Action::Volume(v.percent().round() as u8),
        Command::AdjustVolume(delta) => {
            Action::Volume((i32::from(peer.volume) + delta).clamp(0, 100) as u8)
        }
        Command::Seek { seconds, .. } if seconds.is_finite() && seconds >= 0.0 => {
            Action::Seek(seconds.round() as u32)
        }
        Command::SeekRelative { seconds, .. } => Action::Seek(
            peer.position
                .saturating_add_signed(seconds)
                .min(peer.duration),
        ),
        Command::Queue(QueueAction::ToggleShuffle) => Action::Shuffle,
        Command::Queue(QueueAction::CycleRepeat) => Action::Repeat,
        Command::Edges(EdgeAction::ToggleTrim) => Action::Trim,
        Command::Edges(EdgeAction::CycleFade) => Action::Fade,
        Command::SetMix(_) => Action::Mix,
        Command::Equalizer(EqAction::Enabled(value)) => Action::Enabled(value),
        Command::Equalizer(EqAction::Preamp(db)) => Action::Preamp(db),
        Command::Equalizer(EqAction::Band { index, db }) => Action::Band { index, db },
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Do not disclose path-like labels and never translate an arbitrary track offset.
    #[test]
    fn private_sources_and_missing_rows() {
        assert_eq!(
            resolibre_link::label("smb://example.invalid/share/test"),
            "Audio"
        );
        let s = Snapshot::default();
        assert!(command(&s, Action::Select(42)).is_none());
        assert!(command(&s, Action::Seek(1)).is_none());
        assert!(command(&s, Action::Volume(101)).is_none());
    }

    /// Imported network rows have ordinary queue IDs, but the live stream owns timeline zero.
    #[test]
    fn network_seek_uses_the_playing_stream_identity() {
        let s = Snapshot {
            network: true,
            current: Some(0),
            generation: 18,
            tracks: vec![resolibre_audio::session::TrackLabel {
                network: false,
                lossless: false,
                id: 93,
                title: "Test".into(),
                search_text: String::new(),
                duration_seconds: Some(90),
            }]
            .into(),
            ..Default::default()
        };
        assert!(matches!(
            command(&s, Action::Seek(42)),
            Some(Command::MediaSeek {
                generation: 18,
                id: 0,
                seconds: 42.0,
                relative: false,
            })
        ));
    }

    /// A peer target accepts transport and EQ, with no route for local file or queue edits.
    #[test]
    fn visible_controls_are_a_closed_set() {
        let peer = State {
            position: 100,
            duration: 110,
            playing: true,
            ..Default::default()
        };
        assert!(matches!(
            action(&peer, Command::TogglePause),
            Some(Action::Play(false))
        ));
        assert!(matches!(
            action(
                &peer,
                Command::SeekRelative {
                    generation: 0,
                    seconds: 30
                }
            ),
            Some(Action::Seek(110))
        ));
        assert!(matches!(
            action(&peer, Command::Queue(QueueAction::ToggleShuffle)),
            Some(Action::Shuffle)
        ));
        assert!(action(&peer, Command::RemoveTracks(vec![1])).is_none());
        assert!(action(&peer, Command::Open(Vec::new())).is_none());
        assert!(action(&peer, Command::AnalyzeAll).is_none());
    }
}
