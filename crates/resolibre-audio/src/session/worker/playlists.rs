//! Switch temporary queues without serializing logins or replacing the saved Library.
use super::Worker;
use crate::network::Directory;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

impl Worker {
    /// Capture the original selection once. Restoring uses the exact per-occurrence login.
    pub(super) fn switch_playlists(&mut self, selection: Option<Arc<[PathBuf]>>) {
        let (logins, keys) = if let Some(paths) = selection {
            if self.snapshot.library.is_none() {
                let mut library = self.snapshot.saved.clone();
                library.current = self.queue.current();
                self.snapshot.library = Some(library);
                self.library_logins = self
                    .queue
                    .entries()
                    .iter()
                    .map(|entry| self.connections.get(&entry.id).cloned())
                    .collect();
            }
            let logins = self.playlist_logins(&paths);
            let keys = self.playlist_keys(&paths);
            self.replace_selection(paths.to_vec(), (!paths.is_empty()).then_some(0));
            (logins, keys)
        } else {
            let Some(library) = self.snapshot.library.take() else {
                return;
            };
            self.replace_selection(library.paths.to_vec(), library.current);
            (std::mem::take(&mut self.library_logins), library.label_keys)
        };

        for (entry, key) in self.queue.entries().iter().zip(keys.iter()) {
            self.metadata.bind_key(entry.id, *key);
        }
        for (entry, login) in self.queue.entries().iter().zip(logins) {
            if let Some(folder) = login {
                self.metadata
                    .bind_key(entry.id, folder.label_key(&entry.source));
                self.connections.insert(entry.id, folder);
                self.metadata.defer_network(entry.id);
            }
        }
        self.metadata.publish_keys(&self.queue, &mut self.snapshot);
    }

    /// Reconnecting from a playlist can supply missing offline hints to a legacy Library.
    /// Only fill matching references. Never change an existing account or transfer a login.
    pub(super) fn share_library_keys(&mut self) {
        let Some(library) = &mut self.snapshot.library else {
            return;
        };
        let active = &self.snapshot.saved;
        let keys = unique_keys([active]);
        for (index, path) in library.paths.iter().enumerate() {
            let Some(key) = keys.get(path.as_os_str()) else {
                continue;
            };
            if *key == [0; 32] {
                continue;
            }
            if library.label_keys.is_empty() {
                library.label_keys = vec![[0; 32]; library.paths.len()].into();
            }
            if library.label_keys[index] == [0; 32] {
                Arc::make_mut(&mut library.label_keys)[index] = *key;
            }
        }
    }

    /// A playlist carries paths only. Resolve unambiguous Library references even when offline.
    fn playlist_keys(&self, paths: &[PathBuf]) -> Arc<[[u8; 32]]> {
        let known = unique_keys(self.snapshot.library.iter().chain([&self.snapshot.saved]));
        if known.is_empty() {
            return Arc::default();
        }
        paths
            .iter()
            .map(|path| known.get(path.as_os_str()).copied().unwrap_or_default())
            .collect::<Vec<_>>()
            .into()
    }

    /// Only reuse a live login for the exact reference with one unambiguous account.
    fn playlist_logins(&self, paths: &[PathBuf]) -> Vec<Option<Directory>> {
        let mut known = HashMap::<_, Option<Directory>>::new();
        let original = self
            .snapshot
            .library
            .iter()
            .flat_map(|library| library.paths.iter())
            .zip(self.library_logins.iter().map(Option::as_ref));
        let active = self
            .queue
            .entries()
            .iter()
            .map(|entry| (&entry.source, self.connections.get(&entry.id)));
        for (path, login) in original.chain(active) {
            let Some(login) = login else { continue };
            let slot = known
                .entry(path.as_os_str())
                .or_insert_with(|| Some(login.clone()));
            if slot.as_ref().is_some_and(|other| !other.same_user(login)) {
                *slot = None;
            }
        }
        paths
            .iter()
            .map(|path| known.get(path.as_os_str()).cloned().flatten())
            .collect()
    }
}

/// Two different accounts at the same address make an unscoped playlist path ambiguous.
fn unique_keys<'a>(
    queues: impl IntoIterator<Item = &'a crate::session::SavedSession>,
) -> HashMap<&'a std::ffi::OsStr, [u8; 32]> {
    let mut keys = HashMap::new();
    for queue in queues {
        for (path, key) in queue.paths.iter().zip(queue.label_keys.iter()) {
            if *key == [0; 32] {
                continue;
            }
            let previous = keys.entry(path.as_os_str()).or_insert(*key);
            if *previous != *key {
                *previous = [0; 32];
            }
        }
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::SavedSession;

    /// A duplicated path in different accounts must not inherit either account's display labels.
    #[test]
    fn ambiguous_reference_has_no_offline_key() {
        let path = PathBuf::from("smb://nas/share/song.flac");
        let saved = SavedSession {
            paths: vec![path.clone(), path.clone()].into(),
            label_keys: vec![[1; 32], [2; 32]].into(),
            ..Default::default()
        };
        assert_eq!(unique_keys([&saved])[path.as_os_str()], [0; 32]);
    }
}
