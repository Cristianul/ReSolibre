#!/usr/bin/env python3
"""Exercise real SFTP against a read-only loopback server and a test-only trust file."""

import argparse
import logging
import os
from pathlib import Path
import secrets
import socket
import tempfile
import threading

import paramiko

from check_network_playback import HOST, build_worker, fixture, require, run, snapshot, write_tones


class ReadOnlyMusic(paramiko.SFTPServerInterface):
    """Expose generated regular files and directories only."""

    def __init__(self, server, root):
        """Keep all operations under the test folder."""
        super().__init__(server)
        self.root = root

    def local(self, path):
        """Reject traversal before touching any filesystem entry."""
        parts = path.split("/")
        if ".." in parts or not path.startswith("/"):
            raise ValueError
        return self.root.joinpath(*parts)

    def lstat(self, path):
        """Return attributes without dereferencing any link."""
        try:
            return paramiko.SFTPAttributes.from_stat(self.local(path).lstat())
        except OSError:
            return paramiko.SFTP_NO_SUCH_FILE

    def list_folder(self, path):
        """Include non-audio entries for client-side filtering."""
        return [paramiko.SFTPAttributes.from_stat(item.lstat(), item.name)
                for item in self.local(path).iterdir()]

    def open(self, path, flags, attr):
        """Allow reads only, even when a client requests a different mode."""
        if flags != os.O_RDONLY:
            return paramiko.SFTP_PERMISSION_DENIED
        handle = paramiko.SFTPHandle(flags)
        handle.readfile = self.local(path).open("rb")
        handle.stat = lambda: paramiko.SFTPAttributes.from_stat(os.fstat(handle.readfile.fileno()))
        return handle


class Login(paramiko.ServerInterface):
    """Count authentication requests to prove mismatched hosts never receive a password."""

    def __init__(self, password):
        """Restrict the server to an ephemeral fixture account."""
        self.password = password
        self.attempted = threading.Event()

    def check_auth_password(self, username, password):
        """Check only the generated account."""
        self.attempted.set()
        if username == "listener" and password == self.password:
            return paramiko.AUTH_SUCCESSFUL
        return paramiko.AUTH_FAILED

    def check_channel_request(self, kind, chanid):
        """Allow the SFTP subsystem's session channel only."""
        if kind == "session":
            return paramiko.OPEN_SUCCEEDED
        return paramiko.OPEN_FAILED_ADMINISTRATIVELY_PROHIBITED


def serve(listener, root, key, login, stop):
    """Serve concurrent playback and indexing, closing all transports on teardown."""
    active = []
    listener.settimeout(.1)
    try:
        while not stop.is_set():
            try:
                connection, _ = listener.accept()
            except TimeoutError:
                continue
            transport = paramiko.Transport(connection)
            transport.add_server_key(key)
            transport.set_subsystem_handler("sftp", paramiko.SFTPServer, ReadOnlyMusic, root)
            transport.start_server(event=threading.Event(), server=login)
            active.append(transport)
    finally:
        for transport in active:
            transport.close()


def main():
    """Run login, navigation, streaming, reconnect, tempo and source-integrity checks."""
    logging.disable(logging.CRITICAL)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--wine-worker", type=Path, help="Windows audio unit tests with the embedded reader")
    args = parser.parse_args()
    if args.wine_worker:
        require(os.environ.get("WINEPREFIX"), "use a dedicated Wine prefix")
        binary = args.wine_worker.resolve(strict=True)
        require(binary.suffix == ".exe", "expected a Windows test executable")
    else:
        binary = build_worker()
    with tempfile.TemporaryDirectory() as temporary, socket.socket() as listener:
        root = Path(temporary)
        music = root / "music"
        music.mkdir()
        fixture(music)
        write_tones(root / "local.wav", 48000, 2)
        before = {item: snapshot(item) for item in music.rglob("*") if item.is_file()}
        key = paramiko.RSAKey.generate(2048)
        login = Login(secrets.token_hex(16))
        listener.bind((HOST, 0))
        listener.listen()
        port = listener.getsockname()[1]
        stop = threading.Event()
        peer = threading.Thread(target=serve, args=(listener, music, key, login, stop))
        peer.start()
        try:
            hosts = root / "known_hosts"
            os.environ["RESOLIBRE_TEST_SSH_HOSTS"] = hosts.name if args.wine_worker else str(hosts)
            for identity in [HOST, f"[{HOST}]:{port}"]:
                trusted = key if identity == HOST else paramiko.RSAKey.generate(2048)
                hosts.write_text(f"{identity} ssh-rsa {trusted.get_base64()}\n")
                run(binary, root, "failure", "sftp", port, "clip.wav", login.password)
                require(not login.attempted.is_set(), "unverified host received login")
            hosts.write_text(f"[{HOST}]:{port} ssh-rsa {key.get_base64()}\n")
            run(binary, root, "failure", "sftp", port, "clip.wav", secrets.token_hex(16))
            require(login.attempted.is_set(), "trusted host never reached authentication")
            for case, name in [("capture", "clip.flac"), ("journey", "long.wav"),
                               ("library", "Album"), ("index", "Index"), ("edges", "Trim"), ("mix", "Mix")]:
                if not args.wine_worker or case != "capture":
                    run(binary, root, case, "sftp", port, name, login.password)
            require(before == {item: snapshot(item) for item in music.rglob("*") if item.is_file()},
                    "source mutation")
        finally:
            stop.set()
            peer.join()
    print("PASS SFTP host verification, playback, browsing, reconnect and analysis")


if __name__ == "__main__":
    main()
