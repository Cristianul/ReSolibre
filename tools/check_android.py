"""Exercise the installed app on the dedicated Reso Android AVD with synthetic tracks."""

import argparse
import hashlib
from pathlib import Path
import re
import subprocess
import tempfile
import time
import xml.etree.ElementTree as ET


class Emulator:
    """Drive only the named test AVD, without collecting logs or device metadata."""

    def __init__(self, serial):
        """Refuse physical devices and unrelated emulators before changing state."""
        if not re.fullmatch(r"emulator-[0-9]+", serial):
            raise ValueError("Provide a dedicated emulator serial")
        self.serial = serial
        if self.adb("shell", "getprop", "ro.kernel.qemu") != "1":
            raise ValueError("Expected emulator")
        if self.adb("shell", "getprop", "ro.boot.qemu.avd_name") != "Reso":
            raise ValueError("Use the disposable Reso AVD")

    def adb(self, *args):
        """Keep all subprocess operations scoped and bounded."""
        return subprocess.check_output(
            ["adb", "-s", self.serial, *map(str, args)], timeout=15, text=True
        ).strip()

    def screen(self):
        """Return only accessible controls belonging to the foreground player."""
        raw = self.adb("exec-out", "uiautomator", "dump", "/dev/tty")
        if "<hierarchy" not in raw or "</hierarchy>" not in raw:
            return []
        raw = raw[raw.index("<hierarchy"):]
        root = ET.fromstring(raw.split("</hierarchy>")[0] + "</hierarchy>")
        return [n.attrib for n in root.iter("node") if n.get("package") == "com.resolibre"]

    def find(self, label):
        """Wait for a label in the real UI, independent of screen size and density."""
        for _ in range(4):
            for node in self.screen():
                if label in (node["text"], node["content-desc"]):
                    return node
            time.sleep(0.25)
        raise AssertionError("Missing test control: " + label)

    def press(self, label, hold=False):
        """Use bounds read from the test activity for taps or multi-selection."""
        bounds = self.find(label)["bounds"]
        left, top, right, bottom = map(int, re.findall(r"\d+", bounds))
        center = [(left + right) // 2, (top + bottom) // 2]
        if hold:
            self.adb("shell", "input", "swipe", *center, *center, 720)
        else:
            self.adb("shell", "input", "tap", *center)
        time.sleep(0.45)

    def session(self, state):
        """Verify the Android media session rather than only the play button."""
        dump = self.adb("shell", "dumpsys", "media_session")
        session = dump.partition("package=com.resolibre")[2].split("package=")[0]
        if f"state=PlaybackState {{state={state}" not in session:
            raise AssertionError("Missing Android playback state " + state)

    def seed(self, folder):
        """Create read-only music fixtures only if absent. Never overwrite an existing track."""
        expected = {}
        for index in (1, 2, 3, 4):
            name = "ResoCover.mp3" if index == 4 else f"ResoFixture{index}.flac"
            path = folder / name
            remote = "/sdcard/Music/" + name
            signal = f"sine=frequency={index*440}:duration=90"
            if index == 3:
                signal = (r"aevalsrc=if(between(t\,2\,18)*lt(mod(t\,0.5)\,0.05)"
                          r"\,sin(2*PI*440*t)*0.4\,0):s=44100:d=20")
            cover = []
            if index == 4:
                logo = Path(__file__).resolve().parents[1] / "apps/mobile/assets/resolibre.png"
                cover = [
                    "-i", str(logo), "-map", "0:a", "-map", "1:v",
                    "-c:a", "libmp3lame", "-b:a", "192k", "-c:v", "copy",
                    "-disposition:v", "attached_pic", "-id3v2_version", "3",
                    "-metadata", "artist=Test artist", "-metadata", "album=Cover test",
                ]
            subprocess.run([
                "ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                signal, *cover, "-ac", "2",
                "-metadata", f"title=AAA Lab {index}", str(path)
            ], check=True, timeout=15)
            digest = hashlib.sha256(path.read_bytes()).hexdigest()
            if self.adb("shell", f"if test -e {remote}; then echo found; fi") != "found":
                self.adb("push", path, remote)
            expected[remote] = digest
            self.verify({remote: digest})
            self.adb("shell", "am", "broadcast", "-a", "android.intent.action.MEDIA_SCANNER_SCAN_FILE",
                     "-d", "file://" + remote)
        return expected

    def verify(self, expected):
        """Verify byte preservation before and after queue operations."""
        for path, digest in expected.items():
            if self.adb("shell", "sha256sum", path).split()[0] != digest:
                raise AssertionError("Unexpected content at fixture location")

    def journey(self):
        """Check startup, media controls, background playback and non-destructive queue edits."""
        with tempfile.TemporaryDirectory() as folder:
            original = self.seed(Path(folder))
        self.adb("shell", "pm", "grant", "com.resolibre", "android.permission.READ_MEDIA_AUDIO")
        self.adb("shell", "am", "start", "-S", "-n", "com.resolibre/.MainActivity")
        self.press("Library")
        self.press("Scan music")
        # Start an unmeasured song. Verify the clipped duration in this same play,
        # without requiring a second visit to install a new source.
        self.press("AAA Lab 3")
        time.sleep(2)
        self.session("PLAYING")
        self.adb("shell", "input", "keyevent", "KEYCODE_MEDIA_PAUSE")
        time.sleep(1)
        self.session("PAUSED")
        if self.find("Trim")["selected"] != "true":
            self.press("Trim")
        self.find("0:15")
        for value in ("Lossless", "FLAC", "24-bit", "44.1 kHz", "Stereo", "120 BPM"):
            self.find(value)
        before = self.find("Shuffle")["selected"]
        self.press("Shuffle")
        if self.find("Shuffle")["selected"] == before:
            raise AssertionError("Shuffle did not toggle")
        self.press("Shuffle")
        if self.find("Shuffle")["selected"] != before:
            raise AssertionError("Shuffle did not restore")
        self.press("EQ")
        self.press("Reset to flat")
        self.press("EQ off")
        self.find("EQ on")
        self.find("1k")
        self.adb("shell", "input", "keyevent", "KEYCODE_MEDIA_PLAY")
        time.sleep(1)
        self.adb("shell", "input", "keyevent", "HOME")
        time.sleep(1)
        self.session("PLAYING")
        self.adb("shell", "input", "keyevent", "KEYCODE_MEDIA_PAUSE")
        time.sleep(1)
        self.session("PAUSED")
        self.adb("shell", "am", "start", "-n", "com.resolibre/.MainActivity")
        self.press("Library")
        self.press("AAA Lab 4")
        # A ticking seek bar prevents Android's accessibility dump from reaching idle.
        time.sleep(1)
        self.session("PLAYING")
        self.adb("shell", "input", "keyevent", "KEYCODE_MEDIA_PAUSE")
        self.find("MP3")
        self.find("192 kbps")
        self.find("Test artist")
        if any(node["text"] in ("FLAC", "Lossless", "24-bit", "120 BPM") for node in self.screen()):
            raise AssertionError("Previous track facts leaked into MP3")
        self.press("Library")
        self.press("AAA Lab 1", hold=True)
        self.press("AAA Lab 2")
        self.find("2 selected")
        self.press("Remove")
        if any(node["text"] in ("AAA Lab 1", "AAA Lab 2") for node in self.screen()):
            raise AssertionError("Removed rows remain in queue")
        self.find("AAA Lab 3")
        self.verify(original)
        self.press("Scan music")
        self.find("AAA Lab 2")
        print("PASS Android playback, format, BPM, shuffle, EQ, media session, queue and source preservation")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--serial", required=True)
    Emulator(parser.parse_args().serial).journey()
