"""Build offline desktop installers from a release binary and reviewed dependency files."""

import argparse
import hashlib
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

from install_desktop import desktop_entry

ROOT = Path(__file__).resolve().parents[1]
ASSETS = ROOT / "apps/desktop/ui/assets"
PACKAGING = ROOT / "packaging"
VERSION = "0.1.0-alpha.2"


def copy_file(source, destination):
    """Copy one required regular file, without silently collecting nearby user files."""
    if source.is_symlink() or not source.is_file():
        raise ValueError(f"Missing or linked package input: {source.name}")
    destination.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(source, destination)
    destination.chmod(0o644)


def stage_licenses(destination, notices):
    """Ship the project terms, artwork and decoder notices with each installation."""
    for source in (ROOT / "LICENSE", ASSETS / "LICENSE-lucide", ASSETS / "LICENSE-emoji",
                   ROOT / "licenses/lossprint-MIT.txt", ROOT / "licenses/tract-MIT.txt",
                   ROOT / "crates/resolibre-audio/native/ladspa/COPYING",
                   ROOT / "crates/resolibre-audio/native/ladspa/ladspa.h"):
        copy_file(source, destination / source.name)
    copy_file(notices, destination / "THIRD-PARTY-NOTICES.txt")


def stage_runtime(runtime, payload):
    """Pin each Windows helper and notice before generating elevated installer commands."""
    manifest = PACKAGING / "windows-runtime.sha256"
    for line in manifest.read_text().splitlines():
        digest, name = line.split("  ")
        if not re.fullmatch(r"(network/)?[A-Za-z0-9_][A-Za-z0-9_.-]*", name):
            raise ValueError("Invalid runtime filename")
        source = runtime / name
        if not source.resolve().is_relative_to(runtime.resolve()):
            raise ValueError("Runtime input outside staging directory")
        destination = payload / name
        copy_file(source, destination)
        with destination.open("rb") as stream:
            if hashlib.file_digest(stream, "sha256").hexdigest() != digest:
                raise ValueError(f"Unexpected runtime digest: {name}")


def write_file_lists(work):
    """Use one exact list for install and removal. Never remove unknown files recursively."""
    install = []
    remove = []
    for folder in ("", "licenses", "network"):
        suffix = "\\" + folder if folder else ""
        target = "$INSTDIR" + suffix
        install.append(f'SetOutPath "{target}"')
        for path in sorted((work / "payload" / folder).iterdir()):
            if path.is_file():
                install.append(f'File "payload{suffix}\\{path.name}"')
                remove.append(f'Delete /REBOOTOK "{target}\\{path.name}"')
        if folder:
            remove.append(f'RMDir "{target}"')
    (work / "install.nsh").write_text("\n".join(install) + "\n")
    (work / "remove.nsh").write_text("\n".join(remove) + "\n")


def check_player(binary, windows):
    """Reject mixed platforms, console builds and Windows players without resources."""
    with binary.open("rb") as stream:
        header = stream.read(64)
        if not windows:
            if header[:6] != b"\x7fELF\x02\x01" or header[18:20] != b"\x3e\x00":
                raise ValueError("Expected an x86-64 Linux player")
            return

        if len(header) != 64 or header[:2] != b"MZ":
            raise ValueError("Missing Windows executable header")
        stream.seek(int.from_bytes(header[60:64], "little"))
        pe = stream.read(160)
        if len(pe) != 160 or pe[:6] != b"PE\0\0\x64\x86" or pe[24:26] != b"\x0b\x02":
            raise ValueError("Expected a Windows x64 player")
        # Offsets from the PE signature for the PE32+ subsystem and resource directory.
        if pe[92:94] != b"\x02\x00" or not int.from_bytes(pe[152:156], "little"):
            raise ValueError("Expected a GUI player with embedded Windows resources")


def build_windows(work, options):
    """Build the x64 setup from an isolated file tree using NSIS."""
    payload = work / "payload"
    stage_runtime(options.runtime, payload)
    stage_licenses(payload / "licenses", options.notices)
    copy_file(options.binary, payload / "resolibre-desktop.exe")
    copy_file(ROOT / "apps/desktop/resolibre.ico", work / "resolibre.ico")
    copy_file(PACKAGING / "windows.nsi", work / "windows.nsi")
    write_file_lists(work)
    subprocess.run(["makensis", "-V2", f"-DVERSION={VERSION}", "windows.nsi"], cwd=work, check=True)
    shutil.copyfile(work / "ReSolibre-Setup.exe", options.output / f"ReSolibre-{VERSION}-Setup.exe")


def stage_linux(root, options):
    """Build the shared Linux installation tree without touching any home directory."""
    player = root / "usr/bin/resolibre-desktop"
    copy_file(options.binary, player)
    player.chmod(0o755)
    stage_licenses(root / "usr/share/licenses/resolibre", options.notices)
    copy_file(ASSETS / "resolibre.png", root / "usr/share/icons/hicolor/256x256/apps/resolibre.png")
    entry = root / "usr/share/applications/resolibre.desktop"
    entry.parent.mkdir(parents=True)
    entry.write_text(desktop_entry("/usr/bin/resolibre-desktop", "resolibre"))
    subprocess.run(["desktop-file-validate", entry], check=True)


def build_rpm(work, options):
    """Let RPM derive native shared-library requirements from the installed executable."""
    version = VERSION.replace("-", "~")
    subprocess.run(["rpmbuild", "-bb", "--define", f"_topdir {work}",
                    "--define", "_binary_payload w6.zstdio",
                    "--define", f"_sourcedir {work}/payload", "--define", f"appversion {version}",
                    PACKAGING / "resolibre.spec"], check=True)
    package, = (work / "RPMS").glob("*/*.rpm")
    shutil.copyfile(package, options.output / package.name)


def build_deb(work, options):
    """Declare the glibc symbol floor of this binary so older systems reject it at install."""
    root = work / "payload"
    symbols = subprocess.check_output(["readelf", "--version-info", root / "usr/bin/resolibre-desktop"],
                                      text=True)
    versions = re.findall(r"GLIBC_(\d+)\.(\d+)(?:\.(\d+))?", symbols)
    floor = max(tuple(int(part) for part in version if part) for version in versions)
    glibc = ".".join(map(str, floor))
    version = VERSION.replace("-", "~")
    control = root / "DEBIAN/control"
    control.parent.mkdir()
    control.write_text(
        f"Package: resolibre\nVersion: {version}-1\nArchitecture: amd64\n"
        "Maintainer: ReSolibre <47301749+Cristianul@users.noreply.github.com>\n"
        f"Depends: libc6 (>= {glibc}), libgcc-s1, libfontconfig1, libmpv2, ffmpeg, python3\n"
        "Recommends: libsmb2-7, libssh2-1t64 | libssh2-1\n"
        "Description: ReSolibre desktop music player for local and network sources\n"
    )
    destination = options.output / f"resolibre_{version}-1_amd64.deb"
    subprocess.run(["dpkg-deb", "--root-owner-group", "--build", root, destination], check=True)


def main():
    """Package one format from explicit inputs and leave intermediate files in temporary storage."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("format", choices=["rpm", "deb", "windows"])
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--notices", type=Path, required=True)
    parser.add_argument("--runtime", type=Path)
    parser.add_argument("--output", type=Path, default=ROOT / "dist")
    options = parser.parse_args()
    if options.format == "windows" and not options.runtime:
        parser.error("Windows setup requires --runtime")
    check_player(options.binary, options.format == "windows")
    options.output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="resolibre-package-") as directory:
        work = Path(directory)
        if options.format == "windows":
            build_windows(work, options)
        else:
            stage_linux(work / "payload", options)
            if options.format == "rpm":
                build_rpm(work, options)
            else:
                build_deb(work, options)


if __name__ == "__main__":
    main()
