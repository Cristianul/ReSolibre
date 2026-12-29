# Desktop installers

## Read When

Packaging local x86-64 alpha builds, checking shortcuts or testing removal.

## Do Not Read For

[Building the player](local-builds.md) or [release approval](../architecture/target/delivery-and-licensing.md).

## Current Behavior

Use Python 3.11+ on Linux or Windows. Supply the matching reviewed third-party notices
and an optimized executable. Each invocation writes one artifact to dist/.
The packaging step uses local files only. It never publishes an artifact.

```sh
python3 tools/package_desktop.py rpm --binary target/x86_64-unknown-linux-gnu/release/resolibre-desktop --notices "$NOTICES"
python3 tools/package_desktop.py deb --binary target/x86_64-unknown-linux-gnu/release/resolibre-desktop --notices "$NOTICES"
python3 tools/package_desktop.py windows --binary "$PLAYER_EXE" --runtime "$RUNTIME" --notices "$NOTICES"
```

Linux needs desktop-file-validate and either rpmbuild or dpkg-deb with
readelf. Open the package with the system package manager. Both install
/usr/bin/resolibre-desktop, a menu launcher and a hicolor icon. Users can
copy /usr/share/applications/resolibre.desktop to their desktop if supported.
Package managers resolve system libraries and remove the package by name
(resolibre). The local development launcher takes precedence for its owner.

For Windows packages put makensis on PATH. Native Windows builds use the
standard NSIS Unicode stub, Linux builds the amd64-unicode stub. Both
install the x64 player and use the 64-bit registry. The GUI player embeds the
application icon at link time. Setup requests administrator rights, installs
in Program Files, registers Installed apps and Start Menu, and offers a
desktop shortcut. Close the player before upgrading or uninstalling.
Setup includes the runtime for offline use. The input directory must contain
the exact files in packaging/windows-runtime.sha256. The reference set uses
shinchiro libmpv afd386480c, Gyan FFmpeg 9.1 essentials, CPython 3.14.11
embedded and the [network DLLs](../testing/smb-playback-validation.md).
Review origins, corresponding sources, build options and notices before
external redistribution. Installers are unsigned local builds.

## Key Files

- [Packager](../../tools/package_desktop.py), [RPM spec](../../packaging/resolibre.spec)
- [Setup](../../packaging/windows.nsi), [resource](../../apps/desktop/resolibre.rc)
- [Launcher identity](../../tools/install_desktop.py)

## Tests

Run `python3 -m unittest discover -s tools -p 'test_*desktop.py'`.
Check both Linux package manifests, dependencies and launchers. In an
isolated Windows environment install, start the player, reinstall and
uninstall. Check both shortcuts and retain a marker in the profile.

## Edge Cases

The glibc floor depends on the build host. Build on a compatible system if
the package manager rejects a newer requirement. A changed Windows helper
or missing notice fails packaging. Uninstall lists individual payload files,
leaving unrelated files, user profiles and music outside its removal scope.

## Related Docs

[Native Windows](windows-native.md) · [Linux environment](native-environment.md)
