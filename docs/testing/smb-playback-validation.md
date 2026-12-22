# Network playback validation

Linux x86_64, 2026-12-22. Use profile `network-playback`. All servers were
isolated by request. The [stress plan](../plans/smb-playback-plan.md) stays active.

## Reproduction

Follow the [native setup](../development/native-environment.md). The reader uses
`/usr/bin/python3` on Linux. For SMB use [libsmb2 7.0.0](https://github.com/sahlberg/libsmb2/releases/tag/libsmb2-7.0.0)
(LGPL-2.1-or-later). Observed tag archive SHA-256
`494c238c7b067781d5ceaa89bb588add88d3e6ad3733fb1f65d296ac23fc5590`.
From a separate source directory run
`cmake -B build -DENABLE_LIBKRB5=OFF -DENABLE_GSSAPI=OFF -DCMAKE_BUILD_TYPE=Release`
and `cmake --build build --target smb2`. Put `build/lib/libsmb2.so.7.0.0` at
`.local/native/usr/lib64/libsmb2.so.7` or install this ABI through the system.
Rebuild the player after changing the embedded reader. Tests use FFmpeg and OpenSSL.

```sh
python3 -m venv .local/network/env
.local/network/env/bin/python -m pip install impacket==0.13.1 pyftpdlib==2.2.0 pyOpenSSL
export LD_LIBRARY_PATH="$PWD/.local/native/usr/lib64:${LD_LIBRARY_PATH}"
export LIBRARY_PATH="$PWD/.local/native/usr/lib64:${LIBRARY_PATH}"
.local/network/env/bin/python tools/check_network_playback.py
```

Append `--desktop` on an isolated X11 display. Only the test reader trusts the
temporary FTPS CA. On Linux with unprivileged user/network namespaces, Samba
and iproute2, also run as an ordinary user
`.local/network/env/bin/python tools/check_encrypted_share.py /path/to/libuid_wrapper.so`.
Use the trusted Samba uid_wrapper test package. The private server uses only
loopback and a disposable account database, with SMB3 encryption required.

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

- 33 Linux loopback cases plus three encrypted Samba cases passed. Signed
  and guest SMB2, encrypted SMB3, anonymous FTP and explicit FTPS covered
  libmpv playback. Timed PCM capture checked 440/880 Hz channel markers.
  WAV/FLAC journeys tested pause, seek to 103 s, rapid/stale seeks and recovery.
- Recursive import, nested names, empty and missing folders, paused Next,
  removal, offline restore, explicit reconnect and Replace passed. So did
  rejection of broken media, bad login, SMB1, unsupported encryption and
  invalid CA. Stalled listings cancelled within two seconds. Blocked reads
  and opens exercised Stop, shutdown and timeouts. Source hashes, names,
  modes and modification times matched. The SMB2 fixture rejects writes.
- Isolated KDE/XWayland exercised keyboard entry, direct preview, seek,
  dragging an album into Library, cancelling another import, Up and playback.
  Compiled gesture tests cover file and folder drops and outside release.
- Six Wine cases passed for SMB and FTP, including the library journey,
  seek and missing files. The staged runtime includes Unicode support for IDNA.
  The Windows GUI opened Player and Library with no display override and
  hid both on close in a private Wine prefix. Windows media session support
  was unavailable in Wine. The local cross-build staged libmpv and the network
  runtime only. Supply FFmpeg and ffprobe for the separate analysis workflows.
- The serial workspace run passed 336 tests with 53 ignored. An earlier
  local MIX readiness timeout remains intermittent. An offline Rust audit
  previously reported RUSTSEC-2026-0459 and RUSTSEC-2026-0433. No new Rust
  packages were added.

## Remaining evidence

No physical NAS, Windows hardware session, physical listening, exhaustive
fault matrix or statistical latency/resource acceptance. FTPS and SMB3
encryption were exercised on Linux. No password persistence or disk audio cache.
