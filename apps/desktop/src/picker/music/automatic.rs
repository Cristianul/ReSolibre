//! Restore the saved music service only after an authenticated device connects.
use super::{Browser, Directory, Login, Recent};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread::JoinHandle;

type Views = Result<Option<Vec<Directory>>, &'static str>;

struct Attempt {
    peer: u64,
    cancel: Arc<AtomicBool>,
    worker: JoinHandle<Views>,
}

#[derive(Default)]
pub(crate) struct AutoLogin {
    disabled: bool,
    job: Option<Attempt>,
}

impl AutoLogin {
    /// A shutdown must retain the profile lease until its reader exits.
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// Do not reopen a manually disconnected service or supersede a manual login.
    pub fn disable(&mut self) {
        self.disabled = true;
    }

    /// Try once per launch, without polling the vault while offline or after a failure.
    pub fn poll(
        &mut self,
        peer: Option<u64>,
        profile: impl FnOnce() -> Option<PathBuf>,
    ) -> Option<Browser> {
        if let Some(job) = &self.job {
            if self.disabled || peer != Some(job.peer) {
                job.cancel.store(true, Ordering::Release);
            }
            if !job.worker.is_finished() {
                return None;
            }
            let job = self.job.take()?;
            let result = job.worker.join();
            if job.cancel.load(Ordering::Acquire) {
                return None;
            }
            self.disabled = true;
            return match result {
                Ok(Ok(Some(views))) => Browser::hidden(views)
                    .map_err(|_| {
                        eprintln!("warn: cannot initialize paired music browser");
                    })
                    .ok(),
                Ok(Ok(None)) => None,
                _ => {
                    eprintln!("warn: saved Jellyfin login unavailable, connect on desktop");
                    None
                }
            };
        }
        if self.disabled {
            return None;
        }
        let peer = peer?;
        let path = profile()?;
        self.start(peer, move |cancel| restore(&path, cancel, Login::connect));
        None
    }

    /// Keep password lookup and all network reads on one cancellable worker.
    fn start(&mut self, peer: u64, read: impl FnOnce(&AtomicBool) -> Views + Send + 'static) {
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let result = std::thread::Builder::new()
            .name("paired-jellyfin".into())
            .spawn(move || read(&flag));
        match result {
            Ok(worker) => {
                self.job = Some(Attempt {
                    peer,
                    cancel,
                    worker,
                })
            }
            Err(_) => {
                self.disabled = true;
                eprintln!("warn: cannot start paired Jellyfin login");
            }
        }
    }
}

/// Apply the same origin and legacy checks as the picker. Never rewrite saved settings.
fn restore(
    profile: &Path,
    cancel: &AtomicBool,
    connect: impl FnOnce(&mut Login, Option<&Path>) -> Result<Directory, &'static str>,
) -> Views {
    let Some(recent) = Recent::load_for_picker(profile)? else {
        return Ok(None);
    };
    if !recent.saved
        || !resolibre_audio::network::is_jellyfin(&recent.address)
        || cancel.load(Ordering::Acquire)
    {
        return Ok(None);
    }
    let mut login = Login {
        address: recent.address,
        account: recent.account,
        saved: true,
        remember: true,
        password: String::new(),
    };
    let directory = connect(&mut login, Some(profile))?;
    if cancel.load(Ordering::Acquire) {
        return Ok(None);
    }
    directory.music_views(cancel).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::picker::music::history::FILE;
    use std::time::{Duration, Instant};

    /// Simulate a saved location without ever touching the workstation password store.
    fn save(profile: &Path, address: &str, saved: bool) {
        let bytes = serde_json::to_vec(&(address, "listener", saved)).unwrap();
        crate::profile_storage::write(profile, FILE, &bytes).unwrap();
    }

    /// Only confirmed account-wide Jellyfin origins may consult the vault.
    #[test]
    fn unrelated_or_unconfirmed_locations_stay_offline() {
        let root = tempfile::tempdir().unwrap();
        for (address, saved) in [
            ("smb://nas/music/", true),
            ("jellyfin://nas:443/", false),
            ("jellyfin://nas/", true),
            (
                "jellyfin://nas:443/Music [11111111111111111111111111111111]/",
                true,
            ),
        ] {
            save(root.path(), address, saved);
            let views = restore(root.path(), &AtomicBool::new(false), |_, _| {
                panic!("vault read")
            });
            assert!(views.unwrap().is_none());
        }
    }

    /// A disconnected peer cannot trigger profile reads or publish a stale completion.
    #[test]
    fn login_is_scoped_to_the_paired_session() {
        let mut login = AutoLogin::default();
        assert!(login.poll(None, || panic!("offline")).is_none());
        login.start(1, |_| Ok(None));
        let deadline = Instant::now() + Duration::from_secs(3);
        while login.busy() {
            assert!(login.poll(Some(2), || panic!("overlap")).is_none());
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(!login.disabled);
        login.disable();
        assert!(
            login
                .poll(Some(2), || panic!("manual disconnect"))
                .is_none()
        );
    }

    /// A cold launch reaches Albums with no picker or visible service window.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "run tools/check_jellyfin.py"]
    fn saved_catalog() {
        use std::io::Read;
        let (port, password): (u16, String) =
            serde_json::from_reader(std::io::stdin().take(512)).unwrap();
        i_slint_backend_testing::init_no_event_loop();
        let root = tempfile::tempdir().unwrap();
        let address = format!("jellyfin+http://127.0.0.1:{port}/");
        save(root.path(), &address, true);
        let path = root.path().to_owned();
        let mut login = AutoLogin::default();
        login.start(7, move |cancel| {
            restore(&path, cancel, |draft, profile| {
                assert!(draft.saved && profile == Some(path.as_path()));
                assert_eq!(draft.address, address);
                Directory::new(&draft.address, &draft.account, &password)
            })
        });
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut browser = loop {
            if let Some(browser) = login.poll(Some(7), || panic!("second login")) {
                break browser;
            }
            assert!(login.busy() && Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        };
        loop {
            assert!(browser.poll().is_none());
            let page = browser.remote_page().unwrap();
            assert!(!browser.visible() && !page.failed);
            if !page.busy {
                assert_eq!(page.rows[0].title, "Record");
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(login.poll(Some(7), || panic!("second login")).is_none());
    }
}
