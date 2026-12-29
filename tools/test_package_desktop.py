"""Regression checks for installer inputs and removal boundaries."""

from pathlib import Path
import hashlib
import tempfile
import unittest
from unittest.mock import patch

import package_desktop as package


class PackageChecks(unittest.TestCase):
    """Use disposable source and package roots without invoking a system installer."""

    def setUp(self):
        """Create one pinned fixture and a nearby private file outside the manifest."""
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.work = Path(temporary.name)
        self.runtime = self.work / "runtime"
        self.runtime.mkdir()
        self.payload = self.work / "payload"
        self.helper = self.runtime / "helper.dll"
        self.helper.write_bytes(b"fixture")
        (self.runtime / "private.txt").write_text("private")
        self.manifest = self.work / "windows-runtime.sha256"
        self.digest = hashlib.sha256(b"fixture").hexdigest()
        self.manifest.write_text(f"{self.digest}  helper.dll\n")
        location = patch.object(package, "PACKAGING", self.work)
        location.start()
        self.addCleanup(location.stop)

    def test_explicit_install_and_removal(self):
        """Ignore foreign files and never emit a recursive directory deletion."""
        package.stage_runtime(self.runtime, self.payload)
        for folder in ("network", "licenses"):
            (self.payload / folder).mkdir()
        (self.payload / "network/python.exe").write_bytes(b"fixture")
        package.write_file_lists(self.work)
        install = (self.work / "install.nsh").read_text()
        remove = (self.work / "remove.nsh").read_text()
        self.assertIn('File "payload\\helper.dll"', install)
        self.assertIn('Delete /REBOOTOK "$INSTDIR\\network\\python.exe"', remove)
        self.assertNotIn("private", install + remove)
        self.assertNotIn("RMDir /r", remove)
        self.assertNotIn("*", remove)

    def test_changed_binary_fails_closed(self):
        """Reject runtime files with changed contents."""
        self.helper.write_bytes(b"changed")
        with self.assertRaises(ValueError):
            package.stage_runtime(self.runtime, self.payload)

    def test_link_fails_closed(self):
        """Reject links even when their target matches the expected digest."""
        self.helper.unlink()
        (self.work / "outside").write_bytes(b"fixture")
        try:
            self.helper.symlink_to(self.work / "outside")
        except OSError as error:
            if getattr(error, "winerror", None) == 1314:
                self.skipTest("Windows requires permission to create symbolic links")
            raise
        with self.assertRaises(ValueError):
            package.stage_runtime(self.runtime, self.payload)

    def test_unsafe_manifest_names(self):
        """Block path traversal and NSIS interpolation before reading a source file."""
        for name in ("../outside", "network/../outside", "$TEMP", 'a"b', "/etc/passwd"):
            self.manifest.write_text(f"{self.digest}  {name}\n")
            with self.assertRaisesRegex(ValueError, "Invalid runtime filename"):
                package.stage_runtime(self.runtime, self.payload)

    def test_require_gui_and_resource_directory(self):
        """Guard against repackaging the console-only Windows alpha."""
        image = bytearray(224)
        image[:2] = b"MZ"
        image[60] = 64
        image[64:70] = b"PE\0\0\x64\x86"
        image[88:90] = b"\x0b\x02"
        for subsystem, resources in ((3, 1), (2, 0), (2, 1)):
            image[156] = subsystem
            image[216] = resources
            self.helper.write_bytes(image)
            if subsystem == 2 and resources:
                package.check_player(self.helper, True)
            else:
                with self.assertRaisesRegex(ValueError, "GUI player"):
                    package.check_player(self.helper, True)
            with self.assertRaisesRegex(ValueError, "Linux player"):
                package.check_player(self.helper, False)
