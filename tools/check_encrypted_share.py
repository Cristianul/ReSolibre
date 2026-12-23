#!/usr/bin/env python3
"""Exercise encrypted SMB3 inside private Linux user and network namespaces."""

import argparse
import logging
import os
from pathlib import Path
import secrets
import socket
import subprocess
import sys
import tempfile
import time

from check_network_playback import build_worker, fixture, require, run, snapshot, write_tones


def configuration(directory):
    """Point all Samba state and the read-only share into the disposable fixture."""
    return f"""[global]
workgroup = WORKGROUP
netbios name = TESTNAS
private dir = {directory}
pid directory = {directory}
lock directory = {directory}
state directory = {directory}
cache directory = {directory}
log file = {directory}/server.log
ncalrpc dir = {directory}/rpc
winbindd socket directory = {directory}/winbind
passdb backend = tdbsam:{directory}/passdb.tdb
guest account = root
server role = standalone server
security = user
server min protocol = SMB3
server smb encrypt = required
smb ports = 15445
interfaces = 127.0.0.1
bind interfaces only = yes
disable netbios = yes
load printers = no
printing = bsd
printcap name = /dev/null
[music]
path = {directory}/music
read only = yes
guest ok = no
"""


def check_large(directory, music, binary, password):
    """Cover both sides of the 50,000-track limit on a private read-only share."""
    tree = music / "Large"
    tree.mkdir()
    for disc in range(200):
        album = tree / f"Album {disc:03d}"
        album.mkdir()
        (album / "cover.jpg").touch()
        for track in range(250):
            (album / f"Track {track:03d}.flac").touch()
    run(binary, directory, "large", "smb3", 15445, "Large", password, account="root")
    (tree / "one-more.flac").touch()
    run(binary, directory, "overflow", "smb3", 15445, "Large", password, account="root")
    require(sum(1 for path in tree.rglob("*.flac") if path.stat().st_size == 0) == 50001,
            "large file fixture changed")


def check(directory, binary, wrapper, large):
    """Serve only generated music to the worker in this loopback-only namespace."""
    music = directory / "music"
    music.mkdir(mode=0o700)
    fixture(music)
    write_tones(directory / "local.wav", 48000, 2)
    before = {item: snapshot(item) for item in music.rglob("*") if item.is_file()}
    config = directory / "smb.conf"
    config.write_text(configuration(directory))
    password = secrets.token_hex(18)
    # This identity exists only in the private Samba database. Namespace UID 0 maps to the caller.
    subprocess.run(["smbpasswd", "-c", config, "-a", "-s", "root"],
                   input=f"{password}\n{password}\n".encode(), check=True, timeout=10,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    env = dict(os.environ, LD_PRELOAD=str(wrapper), UID_WRAPPER="1", UID_WRAPPER_ROOT="1")
    server = subprocess.Popen(["smbd", "-F", "--no-process-group", "-s", config],
                              start_new_session=True, env=env, cwd=directory,
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        time.sleep(1)
        require(server.poll() is None, "private Samba server failed to start")
        run(binary, directory, "shares", "smb3", 15445, "", password, account="root")
        for case, name in [("capture", "clip.flac"), ("journey", "long.wav"), ("library", "Album"), ("index", "Index"), ("edges", "Trim"), ("mix", "Mix")]:
            run(binary, directory, case, "smb3", 15445, name, password, account="root")
        after = {item: snapshot(item) for item in music.rglob("*") if item.is_file()}
        require(before == after, "SMB3 source changed")
        if large:
            check_large(directory, music, binary, password)
    finally:
        server.terminate()
        try:
            server.wait(timeout=5)
        except subprocess.TimeoutExpired:
            server.kill()
            server.wait()


def main():
    """Launch as an ordinary user and refuse any test outside the two private namespaces."""
    logging.disable(logging.CRITICAL)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("uid_wrapper", type=Path, help="trusted Samba test library libuid_wrapper.so")
    parser.add_argument("--large", action="store_true", help="also create 50,001 temporary empty tracks")
    parser.add_argument("--worker", type=Path, help=argparse.SUPPRESS)
    parser.add_argument("--original-network", help=argparse.SUPPRESS)
    args = parser.parse_args()
    wrapper = args.uid_wrapper.resolve(strict=True)
    if args.worker is None:
        require(os.geteuid() != 0, "start this check as an ordinary user")
        binary = build_worker()
        subprocess.run(["unshare", "--map-root-user", "--net", sys.executable,
                        Path(__file__).resolve(), wrapper, "--worker", binary,
                        "--original-network", os.readlink("/proc/self/ns/net"),
                        *(["--large"] if args.large else [])], check=True)
        return
    mapping = Path("/proc/self/uid_map").read_text().split()
    require(len(mapping) == 3 and mapping[0] == "0" and mapping[1] != "0"
            and mapping[2] == "1", "expected private user namespace")
    require(args.original_network and os.readlink("/proc/self/ns/net") != args.original_network
            and {name for _, name in socket.if_nameindex()} == {"lo"},
            "expected private network namespace")
    subprocess.run(["ip", "link", "set", "lo", "up"], check=True, timeout=5)
    with tempfile.TemporaryDirectory(prefix="network-samba-", dir="/tmp") as temporary:
        check(Path(temporary), args.worker, wrapper, args.large)
    print("PASS encrypted SMB3 playback, seeking, import and preservation")


if __name__ == "__main__":
    main()
