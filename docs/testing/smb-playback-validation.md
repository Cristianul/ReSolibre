# Network playback validation

Linux x86_64, 2026-12-22. Profile `network-playback`, isolated servers. The [stress plan](../plans/smb-playback-plan.md) stays active.

## Reproduction

[Native setup](../development/native-environment.md), Linux `/usr/bin/python3`, [libsmb2 7.0.0](https://github.com/sahlberg/libsmb2/releases/tag/libsmb2-7.0.0)
(LGPL-2.1-or-later). Observed tag archive SHA-256
`494c238c7b067781d5ceaa89bb588add88d3e6ad3733fb1f65d296ac23fc5590`.
In a separate source tree run
`cmake -B build -DENABLE_LIBKRB5=OFF -DENABLE_GSSAPI=OFF -DCMAKE_BUILD_TYPE=Release`
and `cmake --build build --target smb2`. Put `build/lib/libsmb2.so.7.0.0` at
`.local/native/usr/lib64/libsmb2.so.7` or install system-wide.
Rebuild after reader changes. Tests need FFmpeg and OpenSSL.

```sh
python3 -m venv .local/network/env
.local/network/env/bin/python -m pip install impacket==0.13.1 pyftpdlib==2.2.0 pyOpenSSL
export LD_LIBRARY_PATH="$PWD/.local/native/usr/lib64:${LD_LIBRARY_PATH}"
export LIBRARY_PATH="$PWD/.local/native/usr/lib64:${LIBRARY_PATH}"
.local/network/env/bin/python tools/check_network_playback.py
```

Append `--desktop` on an isolated X11 display. Only tests trust the FTPS CA.
With user/network namespaces, Samba and iproute2, run unprivileged
`.local/network/env/bin/python tools/check_encrypted_share.py /path/to/libuid_wrapper.so`.
Use Samba uid_wrapper with disposable loopback accounts and encrypted SMB3.
Append `--large` for cancellation, retry and 50,000/50,001 empty FLAC paths.

## SFTP

Linux uses libssh2.so.1. Install Paramiko 4 in the test environment and run
`.local/network/env/bin/python tools/check_sftp.py`. A generated host and
test-only trust file cover wrong port/key, login, browsing, playback, reconnect,
analysis and unchanged inputs. The player never enrolls keys. On Windows add
x64 libssh2.dll and libssh2-LICENSE.txt to the network runtime. Tested build
configuration uses libssh2 1.11.1 with WinCNG and ECDSA enabled.

## Windows

The optional `network` folder next to the executable needs the x64
[CPython 3.14 embedded distribution](https://www.python.org/downloads/release/python-31411/)
(tested 3.14.11) and x64 libsmb2 7.0.0 built shared as `smb2.dll`.
Place both in `.local/native/windows/network` before using the Windows wrapper.
The [builder](../../tools/build_support.py) stages the specified runtime files
after PE checks. Absence of the folder leaves the local build independent.
Keep runtime licenses with any package. No third-party binaries are tracked.

Cross-check used the Windows GNU target with MinGW, libmpv-2.dll and Wine
11.23. With that runtime staged beside the Windows audio unit-test executable,
run the Linux harness with `--wine-worker /path/to/resolibre_audio-….exe`
in an isolated display and private WINEPREFIX. Windows uses an overlapped
pipe and a job object, Linux a private Unix socket. Both cap the helper at
256 MiB, file size at 1 TiB and reads at 64 KiB. These are limits, not RSS
measurements. The helper uses the same OS account.

## Observations

- 47 Linux loopback and seven Samba cases passed, including shares, guest/signed SMB2, SMB3,
  FTP and FTPS. PCM markers verified 440/880 Hz. WAV/FLAC tests covered pause,
  seek to 103 s, stale seeks, stalled reads, cancellation and recovery.
- Signed SMB resumed after handle expiry, rejected a changed file.
  TRIM skipped silence and bypassed unstamped FTP.
- Recursive import, paused Next, removal, offline restore, reconnect and
  Replace passed. Missing/empty folders, malformed media, bad login, SMB1,
  unavailable encryption and invalid CA were rejected. Names, hashes, modes
  and mtimes matched. The SMB2 fixture rejects writes.
- A corrupt file precedes a tagged 12 s, 120 BPM FLAC. Tests check automatic
  tags, tempo, reimport with zero media bytes sent to Rust and forced rereads.
  Isolated KDE/XWayland covers Open, keyboard entry, editing Path, nested
  navigation, drag, append, cancellation, preview, playback and timer/BPM.
- Eight Wine tests passed on SMB and FTP, including indexing, seek and missing files.
  The Windows GUI opened both windows and hid them on close. Windows media
  sessions were unavailable in Wine. The cross-build stages libmpv and
  network dependencies. Supply FFmpeg and ffprobe for covers and full probing.
- Linux UI stopped and retried a Samba scan, then autosaved 50,000 links
  to one FLAC in 500 folders. Analysis started. Completion was not tested.
- Earlier serial run passed 339 tests, skipping 53. MIX timeout did not recur.
  Prior audit flagged RUSTSEC-2026-0459 and RUSTSEC-2026-0433. No new crates.

## Remembered login

Run `cargo test -p resolibre-desktop private_secret_service -- --ignored`
with gnome-keyring-daemon, dbus-run-session, timeout and secret-tool. Private
tests cover a missing vault, save, reconnect, Forget and profile reset.
Isolated UI checks covered SFTP restart and Tab, SMB by IP through share
selection and filtering to recursive import, and Credential Manager under Wine.

## Remaining evidence

No physical NAS, Windows hardware session, physical listening, exhaustive
fault matrix or statistical latency/resource acceptance. FTPS and SMB3
encryption were exercised on Linux. No permanent audio copies.
