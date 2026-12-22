//! Exercise the real credential adapter only with a disposable profile and a private bus.
use super::*;
use std::io::Write;
use std::process::{Command, Stdio};

/// The vault reference is stable across navigation but never shared across security boundaries.
#[test]
fn secret_scope_includes_profile_account_protocol_host_and_port() {
    let profile = Path::new("/test/first");
    let mut recent = Recent {
        address: "smb://nas:445/Album/".into(),
        account: "listener".into(),
        saved: true,
    };
    let key = recent.key(profile).unwrap();
    assert_ne!(key, recent.key(Path::new("/test/second")).unwrap());
    recent.address = "smb://nas:445/".into();
    assert_eq!(key, recent.key(profile).unwrap());
    for address in ["smb3://nas:445/", "smb://other:445/", "smb://nas:1445/"] {
        recent.address = address.into();
        assert_ne!(key, recent.key(profile).unwrap());
    }
    recent.address = "smb://nas:445/".into();
    recent.account = "other".into();
    assert_ne!(key, recent.key(profile).unwrap());
}

/// Run isolated child processes with and without a Secret Service, never the desktop bus.
#[test]
#[ignore = "requires dbus-run-session, gnome-keyring-daemon and secret-tool"]
fn private_secret_service() {
    for case in ["available", "unavailable"] {
        let home = tempfile::tempdir().unwrap();
        let mut command = Command::new("timeout");
        command.arg("25");
        if case == "available" {
            command.args(["dbus-run-session", "--"]);
        } else {
            command.env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/dev/null");
        }
        let status = command
            .env_remove("GNOME_KEYRING_CONTROL")
            .env("HOME", home.path())
            .env("XDG_RUNTIME_DIR", home.path())
            .env("XDG_DATA_HOME", home.path().join("data"))
            .env("XDG_CONFIG_HOME", home.path().join("config"))
            .env("RESOLIBRE_VAULT_CASE", case)
            .arg(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "picker::music::history::tests::private_vault_child",
            ])
            .status()
            .unwrap();
        assert!(status.success(), "private credential test failed");
    }
}

/// Confirm real save, restart, removal, reset and failed-store behavior without logging secrets.
#[test]
#[ignore = "run through private_secret_service"]
fn private_vault_child() {
    let case = std::env::var("RESOLIBRE_VAULT_CASE").unwrap();
    let profile = tempfile::tempdir().unwrap();
    let root = profile.path();
    if case == "available" {
        let mut child = Command::new("gnome-keyring-daemon")
            .args(["--unlock", "--components=secrets"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"isolated test keyring")
            .unwrap();
        assert!(child.wait().unwrap().success());
    }
    let address = "smb://test.invalid/music/";
    let mut login = Login {
        address: address.into(),
        account: "listener".into(),
        password: "private test value".into(),
        saved: false,
        remember: true,
    };
    let password = login.password.clone();
    login.connect(Some(root)).unwrap();
    let result = login.commit(root, address);
    let bytes = std::fs::read_to_string(root.join(FILE)).unwrap();
    assert!(!bytes.contains(&password));
    let recent = Recent::load(root).unwrap().unwrap();
    if case == "unavailable" {
        assert!(result.is_err() && !recent.saved);
        return;
    }
    result.unwrap();
    let key = recent.key(root).unwrap();
    let mut restored = Login {
        address: "smb://another.invalid/music/".into(),
        account: recent.account,
        password: String::new(),
        saved: recent.saved,
        remember: true,
    };
    assert!(restored.connect(Some(root)).is_err());
    assert!(restored.password.is_empty());
    restored.address = address.into();
    restored.connect(Some(root)).unwrap();
    assert!(restored.password == password);
    forget(root).unwrap();
    assert!(vault::read(&key).is_err());
    restored.saved = false;
    restored.commit(root, address).unwrap();
    let lease = profile_storage::share_profile(root).unwrap();
    lease.make_exclusive().unwrap();
    crate::profile_reset::clear(root, crate::profile_reset::Scope::Profile).unwrap();
    assert!(!root.join(FILE).exists());
    assert!(vault::read(&key).is_err());
}
