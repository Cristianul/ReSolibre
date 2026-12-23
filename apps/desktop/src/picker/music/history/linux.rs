//! Secret Service via the system's fixed helper. Only opaque identifiers go in argv.
use super::UNAVAILABLE;
use std::io::{Read, Write};
use std::process::{Command, Stdio};

/// Limit the secret-service prompt lifetime and discard all native diagnostics.
fn run(action: &str, key: &str, password: Option<&str>) -> Result<Vec<u8>, &'static str> {
    let mut command = Command::new("/usr/bin/timeout");
    command.args(["-k", "1", "8", "/usr/bin/secret-tool", action]);
    if password.is_some() {
        let label = if key.starts_with("ReSolibre-devices-") {
            "--label=ReSolibre trusted devices"
        } else {
            "--label=ReSolibre network login"
        };
        command.arg(label);
    }
    let mut child = command
        .args(["application", "ReSolibre", "login", key])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| UNAVAILABLE)?;
    let input = child.stdin.take().ok_or(UNAVAILABLE)?;
    let mut output = Vec::new();
    let result = (|| {
        let mut input = input;
        if let Some(password) = password {
            input.write_all(password.as_bytes())?;
        }
        drop(input);
        if let Some(pipe) = child.stdout.take() {
            pipe.take(1025).read_to_end(&mut output)?;
        }
        Ok::<(), std::io::Error>(())
    })();
    let status = child.wait().map_err(|_| UNAVAILABLE)?;
    // secret-tool returns 1 without diagnostics when the key was already removed.
    let absent = action == "clear"
        && status.code() == Some(1)
        && child
            .stderr
            .take()
            .is_some_and(|mut pipe| matches!(pipe.read(&mut [0]), Ok(0)));
    if (!status.success() && !absent) || result.is_err() || output.len() > 1024 {
        return Err(UNAVAILABLE);
    }
    Ok(output)
}

/// Read one password via a private pipe, never a shell or environment variable.
pub fn read(key: &str) -> Result<String, &'static str> {
    String::from_utf8(run("lookup", key, None)?).map_err(|_| UNAVAILABLE)
}

/// Save a password only after explicit consent.
pub fn store(key: &str, password: &str) -> Result<(), &'static str> {
    run("store", key, Some(password)).map(|_| ())
}

/// Delete only the selected ReSolibre login.
pub fn clear(key: &str) -> Result<(), &'static str> {
    run("clear", key, None).map(|_| ())
}
