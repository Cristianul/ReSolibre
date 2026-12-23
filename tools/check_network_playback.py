#!/usr/bin/env python3
"""Read generated tones through private SMB and FTP peers without using desktop services."""

from contextlib import contextmanager, redirect_stderr
from io import StringIO
import argparse
import json
import logging
import os
import runpy
from pathlib import Path
import secrets
import socket
import shutil
import subprocess
import tempfile
import threading
import wave

from impacket import ntlm, smbserver, smb3structs
from pyftpdlib.authorizers import DummyAuthorizer
from pyftpdlib.handlers import FTPHandler, TLS_FTPHandler
from pyftpdlib.servers import FTPServer
from pyftpdlib.ioloop import IOLoop

from check_audible_playback import write_tones
from check_pcm_conversion import ROOT, build_worker, limit_child_files, snapshot
from pcm_signal import analyze_signal, read_capture, require

HOST = "127.0.0.1"


@contextmanager
def share(directory, password="", modern=True, stalled=None, interrupt=None):
    """Expose just an owned read-only folder on a kernel-assigned loopback port."""
    peer = smbserver.SimpleSMBServer(listenAddress=HOST, listenPort=0)
    peer.setSMB2Support(modern)
    peer.addShare("music", str(directory), readOnly="yes")
    if password:
        peer.addCredential("listener", 1, ntlm.compute_lmhash(password), ntlm.compute_nthash(password))
    server = peer.getServer()
    writes = threading.Event()

    def forbid_write(*args):
        """Fail if the client attempts any write or change of source metadata."""
        writes.set()
        raise PermissionError

    for command in (smb3structs.SMB2_WRITE, smb3structs.SMB2_SET_INFO):
        server.hookSmb2Command(command, forbid_write)
    if interrupt is not None:
        reads = 0

        def interrupt_read(*args):
            """Expire one active handle after successful reads, keeping the server alive."""
            nonlocal reads
            reads += 1
            if reads == 5:
                interrupt()
                return [smb3structs.SMB2Error()], None, 0xC0000128
            return original(*args)

        original = server.hookSmb2Command(smb3structs.SMB2_READ, interrupt_read)
    if stalled:
        entered, release = stalled

        def block_read(*args):
            """Hold an accepted SMB read until after the player has stopped."""
            entered.set()
            release.wait(timeout=10)
            return original(*args)

        original = server.hookSmb2Command(smb3structs.SMB2_READ, block_read)
    thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.05})
    thread.start()
    try:
        yield server.server_address[1]
    finally:
        if stalled:
            release.set()
        server.shutdown()
        thread.join()
        server.server_close()
        require(not writes.is_set(), "SMB write request")


@contextmanager
def ftp(directory, certificate=None, password="", timestamps=True):
    """Serve binary reads only. The optional temporary TLS listener requires both channels."""
    auth = DummyAuthorizer()
    if certificate:
        auth.add_user("listener", password, str(directory), perm="elr")
        handler = type("PrivateTLS", (TLS_FTPHandler,), {
            "tls_control_required": True, "tls_data_required": True,
            "certfile": str(certificate), "keyfile": str(certificate.with_suffix(".key")),
        })
    else:
        auth.add_anonymous(str(directory), perm="elr")
        handler = type("PrivateFTP", (FTPHandler,), {})
    if not timestamps:
        handler.proto_cmds = handler.proto_cmds.copy()
        handler.proto_cmds.pop("MDTM")
    handler.authorizer = auth
    server = FTPServer((HOST, 0), handler, ioloop=IOLoop())
    thread = threading.Thread(target=server.serve_forever,
                              kwargs={"timeout": 0.05, "handle_exit": False})
    thread.start()
    try:
        yield server.socket.getsockname()[1]
    finally:
        server.close_all()
        thread.join(timeout=2)
        require(not thread.is_alive(), "FTP server cleanup")


def fixture(directory):
    """Create short channel markers, a long seek target, and invalid media."""
    short = directory / "clip.wav"
    write_tones(short, 48000, 2)
    with wave.open(str(short)) as source, wave.open(str(directory / "long.wav"), "wb") as target:
        target.setparams(source.getparams())
        frames = source.readframes(source.getnframes())
        for _ in range(40):
            target.writeframes(frames)
    for name in ("clip", "long"):
        subprocess.run(["ffmpeg", "-nostdin", "-loglevel", "error", "-i", directory / f"{name}.wav",
                        directory / f"{name}.flac"], check=True, timeout=15, stderr=subprocess.DEVNULL)
    (directory / "empty.wav").touch()
    (directory / "broken.wav").write_bytes(b"not audio")
    album = directory / "Album"
    (album / "Disc").mkdir(parents=True)
    (album / "Empty").mkdir()
    shutil.copyfile(directory / "long.wav", album / "Disc/First.wav")
    shutil.copyfile(directory / "long.flac", album / "Second.flac")
    (album / "skip.txt").touch()
    index = directory / "Index"
    index.mkdir()
    (index / "Bad.wav").write_bytes(b"not audio")
    trim = directory / "Trim"
    trim.mkdir()
    subprocess.run(["ffmpeg", "-nostdin", "-loglevel", "error", "-f", "lavfi", "-i",
                    "sine=frequency=440:sample_rate=44100:duration=8,adelay=2000:all=1,apad=pad_dur=2",
                    trim / "Silence.flac"], check=True, timeout=15)
    mix = directory / "Mix"
    mix.mkdir()
    # Independent 120 and 125 BPM pulse trains exercise tempo changes across a handover.
    for period, path in [(0.5, index / "Pulse.flac"), (0.48, mix / "Second.flac")]:
        pulse = f"0.1+0.4*exp(-100*mod(t+0.25,{period}))"
        signal = f"sin(2*PI*1000*t)*({pulse})+0.1*sin(2*PI*15000*t)"
        subprocess.run(["ffmpeg", "-nostdin", "-loglevel", "error", "-f", "lavfi", "-i",
                        f"aevalsrc='{signal}':s=44100:d=12", "-metadata", "artist=Loopback",
                        "-metadata", "title=Heartbeat", "-metadata", "album=Test album",
                        "-sample_fmt", "s16", path], check=True, timeout=15)
    shutil.copyfile(index / "Pulse.flac", mix / "First.flac")
    for item in directory.rglob("*"):
        if item.is_file():
            item.chmod(0o444)


def run(binary, directory, case, scheme, port, name, password="", certificate=None, account="listener"):
    """Use stdin for ephemeral test data, checking public output and real captured samples."""
    print(f"Testing {scheme} {case} {name}", flush=True)
    path = "music/" + name if scheme.startswith("smb") else name
    request = [case, scheme, port, path, account if password else "", password]
    env = dict(os.environ, MALLOC_MMAP_THRESHOLD_="131072", RUST_BACKTRACE="0")
    env.pop("RESOLIBRE_TEST_FTPS_CA", None)
    if certificate:
        env["RESOLIBRE_TEST_FTPS_CA"] = str(certificate)
    windows = Path(binary).suffix == ".exe"
    command = ["wine", binary] if windows else [binary]
    command.extend(["--ignored", "--exact", "network::tests::loopback", "--nocapture"])
    timeout = 150 if case in ("large", "overflow") else 20
    if case in ("mix", "mixed"):
        timeout = 40
    result = subprocess.run(command,
                            cwd=directory, env=env, input=json.dumps(request).encode(), timeout=timeout,
                            capture_output=True, preexec_fn=None if windows else limit_child_files)
    log = result.stdout + result.stderr
    for private in [name, password, "listener", HOST, str(directory)]:
        if private:
            require(private.encode() not in log, "private data in diagnostic output")
    if result.returncode:
        for line in log.splitlines():
            if line.startswith(b"stage "):
                print(line.decode("ascii", "replace")[:165])
    require(result.returncode == 0 and b"1 passed" in log, "network playback journey failed")
    if case == "capture":
        capture = directory / "capture.wav"
        rate, samples = read_capture(capture)
        analyze_signal(rate, samples, 48000)
        capture.unlink()


def verify_tls(binary, directory, music, password):
    """Reject the private CA by default, then trust it only in the test reader."""
    cert = directory / "test.pem"
    subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
                    "-subj", "/CN=localhost", "-addext", "subjectAltName=IP:127.0.0.1",
                    "-keyout", cert.with_suffix(".key"), "-out", cert], check=True,
                   timeout=15, stderr=subprocess.DEVNULL)
    with ftp(music, cert, password) as port:
        run(binary, directory, "failure", "ftps", port, "clip.wav", password)
        run(binary, directory, "index", "ftps", port, "Index", password, cert)
        run(binary, directory, "edges", "ftps", port, "Trim", password, cert)
        run(binary, directory, "library", "ftps", port, "Album", password, cert)
        run(binary, directory, "capture", "ftps", port, "clip.flac", password, cert)
        run(binary, directory, "journey", "ftps", port, "long.wav", password, cert)


def desktop_journey(directory, port):
    """Run only on a caller-selected test display with the same generated SMB fixture."""
    result = subprocess.run(["cargo", "test", "--offline", "--locked", "-p", "resolibre-desktop",
                             "--no-run", "--message-format=json"], capture_output=True,
                            cwd=ROOT, timeout=300, check=True)
    binary, = [item["executable"] for item in map(json.loads, result.stdout.splitlines())
               if item.get("executable") and item["profile"]["test"]]
    env = dict(os.environ, RESOLIBRE_NETWORK_TEST_PORT=str(port), MALLOC_MMAP_THRESHOLD_="131072")
    for key in ("XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME"):
        folder = directory / key
        folder.mkdir(mode=0o700)
        env[key] = str(folder)
    result = subprocess.run([binary, "--ignored", "--exact", "ui_tests::native_network_journey"],
                            env=env, cwd=directory, capture_output=True, timeout=22)
    require(result.returncode == 0 and b"1 passed" in result.stdout, "native network UI failed")


def check_cache_scope():
    """Exercise the embedded reader's key policy without contacting any server."""
    directory = ROOT / "crates/resolibre-audio/src/network"
    sftp = runpy.run_path(str(directory / "sftp.py"))
    reader = runpy.run_path(str(directory / "reader.py"), init_globals={"Sftp": sftp["Sftp"]})
    key = reader["cache_key"]
    share = object.__new__(reader["Share"])
    share.initial = (123, 456, [10, 1, 11, 1])
    request = ["smb", "host", 445, "music/song.flac", "account", "temporary"]
    original = key(share, request)
    require(original != bytes(32), "missing SMB cache key")
    for index, value in enumerate(["smb3", "other", 1445, "other/song.flac", "guest"]):
        changed = request.copy()
        changed[index] = value
        require(key(share, changed) != original, "cache crosses sources or accounts")
    request[-1] = "changed"
    require(key(share, request) == original, "secret used for source identity")
    for facts in [(124, 456, [10, 1, 11, 1]), (123, 457, [10, 1, 11, 1]), (123, 456, [10, 1, 12, 1])]:
        share.initial = facts
        require(key(share, request) != original, "stale SMB cache key")
    share.initial = (123, 456, [0] * 4)
    require(key(share, request) == bytes(32), "missing timestamp must bypass cache")
    ssh = object.__new__(sftp["Sftp"])
    ssh.size, ssh.modified, ssh.host_identity = 123, 456, "first"
    request[0] = "sftp"
    first = key(ssh, request)
    ssh.host_identity = "second"
    require(key(ssh, request) != first, "changed SSH host must invalidate the cache")


def main():
    """Run isolated peer, decoder, cancellation, privacy and source preservation checks."""
    logging.disable(logging.CRITICAL)
    check_cache_scope()
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--desktop", action="store_true", help="also exercise an X11 test display")
    parser.add_argument("--wine-worker", type=Path, help="Windows audio test executable with staged runtime")
    args = parser.parse_args()
    if args.wine_worker:
        require(os.environ.get("WINEPREFIX") and not args.desktop, "use a dedicated Wine prefix")
        binary = args.wine_worker.resolve(strict=True)
        require(binary.suffix == ".exe", "expected a Windows test executable")
    else:
        binary = build_worker()
    with tempfile.TemporaryDirectory(prefix="network-audio-") as private:
        directory = Path(private)
        music = directory / "source"
        music.mkdir(mode=0o700)
        fixture(music)
        write_tones(directory / "local.wav", 48000, 2)
        shutil.copyfile(music / "Mix/First.flac", directory / "local.flac")
        before = {item.relative_to(music): snapshot(item) for item in music.rglob("*") if item.is_file()}
        if args.wine_worker:
            for scheme, peer in [("smb", share), ("ftp", ftp)]:
                with peer(music) as port:
                    run(binary, directory, "index", scheme, port, "Index")
                    run(binary, directory, "edges", scheme, port, "Trim")
                    if scheme == "smb":
                        run(binary, directory, "mix", scheme, port, "Mix")
                    run(binary, directory, "library", scheme, port, "Album")
                    run(binary, directory, "journey", scheme, port, "long.wav")
                    run(binary, directory, "failure", scheme, port, "missing.wav")
            require(before == {item.relative_to(music): snapshot(item) for item in music.rglob("*") if item.is_file()}, "source mutation")
            print("PASS Windows SMB and FTP library and playback under Wine")
            return
        password = secrets.token_hex(16)
        interrupted = threading.Event()
        with share(music, password, interrupt=interrupted.set) as port:
            run(binary, directory, "journey", "smb", port, "long.wav", password)
            require(interrupted.is_set(), "SMB handle interruption was not reached")
        replaced = directory / "replacement"
        replaced.mkdir()
        shutil.copyfile(music / "long.wav", replaced / "long.wav")

        def replace_fixture():
            """Simulate a different track occupying the same name during reconnection."""
            shutil.copyfile(music / "clip.wav", replaced / "other.wav")
            os.replace(replaced / "other.wav", replaced / "long.wav")

        with share(replaced, password, interrupt=replace_fixture) as port:
            run(binary, directory, "failure", "smb", port, "long.wav", password)
        with share(music, password) as port:
            run(binary, directory, "index", "smb", port, "Index", password)
            run(binary, directory, "edges", "smb", port, "Trim", password)
            run(binary, directory, "mix", "smb", port, "Mix", password)
            run(binary, directory, "mixed", "smb", port, "Mix", password)
            run(binary, directory, "library", "smb", port, "Album", password)
            for ext in ("wav", "flac"):
                run(binary, directory, "capture", "smb", port, f"clip.{ext}", password)
                run(binary, directory, "journey", "smb", port, f"long.{ext}", password)
            for name in ("missing.wav", "empty.wav", "broken.wav"):
                run(binary, directory, "failure", "smb", port, name, password)
            run(binary, directory, "failure", "smb3", port, "clip.wav", password)
            run(binary, directory, "failure", "smb", port, "clip.wav", secrets.token_hex(16))
            run(binary, directory, "capture", "smb", port, "clip.wav", password)
        with share(music) as port:
            run(binary, directory, "capture", "smb", port, "clip.wav")
            if args.desktop:
                desktop_journey(directory, port)
        for case in ("stall", "shutdown"):
            stalled = (threading.Event(), threading.Event())
            # Impacket prints a traceback when the cancelled reader closes its socket.
            diagnostics = StringIO()
            with redirect_stderr(diagnostics), share(music, stalled=stalled) as port:
                run(binary, directory, case, "smb", port, "long.wav")
                require(stalled[0].is_set(), "blocked read was not reached")
            output = diagnostics.getvalue()
            require(not output or "ConnectionResetError" in output, "unexpected SMB fixture error")
        with share(music, modern=False) as port:
            run(binary, directory, "failure", "smb", port, "clip.wav")
        with ftp(music) as port:
            run(binary, directory, "index", "ftp", port, "Index")
            run(binary, directory, "edges", "ftp", port, "Trim")
            run(binary, directory, "mix", "ftp", port, "Mix")
            run(binary, directory, "library", "ftp", port, "Album")
            for ext in ("wav", "flac"):
                run(binary, directory, "capture", "ftp", port, f"clip.{ext}")
                run(binary, directory, "journey", "ftp", port, f"long.{ext}")
            run(binary, directory, "failure", "ftp", port, "missing.wav")
        with ftp(music, timestamps=False) as port:
            run(binary, directory, "unstamped", "ftp", port, "Trim")
        verify_tls(binary, directory, music, password)
        with socket.socket() as stalled:
            stalled.bind((HOST, 0))
            stalled.listen()
            for scheme in ("smb", "ftp"):
                for case in ("cancel_list", "cancel_index", "stall", "shutdown", "failure"):
                    run(binary, directory, case, scheme, stalled.getsockname()[1], "clip.wav")
        require(before == {item.relative_to(music): snapshot(item) for item in music.rglob("*") if item.is_file()}, "source mutation")
    print("PASS network playback, decoded markers, seek, failure recovery and preservation")


if __name__ == "__main__":
    main()
