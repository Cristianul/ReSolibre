//! Persistent interface preferences; independent of portable playback state.

use crate::{LibraryOrder, PlayerWindow};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InterfaceState {
    pub close_to_tray: bool,
    pub share_media: bool,
    pub spectrum: bool,
    pub equalizer_visible: bool,
    pub library_visible: bool,
    pub library_order: LibraryOrder,
}

impl Default for InterfaceState {
    /// Older profiles retain the original Green theme and both initially visible panels.
    fn default() -> Self {
        Self {
            close_to_tray: true,
            share_media: true,
            spectrum: false,
            equalizer_visible: true,
            library_visible: true,
            library_order: LibraryOrder::Queue,
        }
    }
}

impl InterfaceState {
    /// Captures visibility intent rather than temporary native hiding during startup/shutdown.
    pub fn capture(window: &PlayerWindow) -> Self {
        Self {
            close_to_tray: window.get_close_to_tray(),
            share_media: window.get_share_media(),
            spectrum: window.get_spectrum(),
            equalizer_visible: window.get_eq_expanded(),
            library_visible: window.get_playlist_requested(),
            library_order: window.get_library_order(),
        }
    }

    /// Restores preferences before startup placement; uses the existing EQ resize owner.
    pub fn apply(self, window: &PlayerWindow) {
        window.set_close_to_tray(self.close_to_tray);
        window.set_share_media(self.share_media);
        window.set_spectrum(self.spectrum);
        window.set_playlist_requested(self.library_visible);
        window.set_library_order(self.library_order);
        window.set_eq_expanded(self.equalizer_visible);
        window.invoke_eq_visibility_changed(self.equalizer_visible);
    }
}
