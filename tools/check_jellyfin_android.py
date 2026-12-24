"""Check the installed Android app against a disposable Jellyfin server without Metro."""

import argparse
import tempfile
import threading
import time
import subprocess
import re
from http.server import ThreadingHTTPServer
from pathlib import Path

from check_android import Emulator
from check_jellyfin import Peer


class AndroidPeer(Peer):
    """Serve the browser and the original audio under one login."""

    def do_GET(self):
        """Serve the repeated album through independent, authenticated audio reads."""
        if self.path.startswith("/Audio/"):
            self.server.reads += 1
        super().do_GET()

    def reply(self, body, status=200):
        """Supply two real-duration beats to exercise queue playback and analysis."""
        if isinstance(body, dict) and body.get("Items") and body["Items"][0]["Type"] == "Audio":
            song = dict(body["Items"][0], RunTimeTicks=200000000, Container="flac")
            body = {"Items": [song, dict(song, Name="Next beat", Id="2" * 32)], "TotalRecordCount": 2}
        super().reply(body, status)


def enter(phone, field, value):
    """Type only disposable fixture data into a controlled input."""
    phone.press(field)
    phone.adb("shell", "input", "text", value)
    if "mInputShown=true" in phone.adb("shell", "dumpsys", "input_method"):
        phone.adb("shell", "input", "keyevent", "BACK")


def journey(phone, server):
    """Launch, sign in, drill into an album and verify background playback."""
    phone.adb("shell", "am", "start", "-S", "-n", "com.resolibre/.MainActivity")
    phone.press("Library")
    phone.press("Browse Jellyfin")
    enter(phone, "Server address", f"http://10.0.2.2:{server.server_port}")
    enter(phone, "Username", "listener")
    server.case = "denied"
    enter(phone, "Password", "fixture")
    phone.press("Connect")
    phone.find("Jellyfin unavailable. Check the address, login and network access.")
    if server.logins != 1 or server.visits:
        raise AssertionError("Denied login reached catalog")
    server.case = "catalog"
    enter(phone, "Password", "fixture")
    phone.press("Connect")
    # The catalog opens directly under one toolbar. Neither panel takes space at rest.
    phone.find("Open Record")
    phone.press("Toggle search")
    phone.find("Search Jellyfin")
    phone.press("Toggle search")
    phone.press("Jellyfin menu, Albums")
    phone.find("Artists")
    phone.press("Jellyfin menu, Albums")
    phone.find("Open Record")
    if any(n["content-desc"] in ("Artists", "Search Jellyfin") for n in phone.screen()):
        raise AssertionError("Closed navigation still occupies the catalog")
    # Direct Play imports only its own row, without asking for a Library operation.
    phone.press("Open Record")
    phone.press("Play A/B")
    time.sleep(2)
    phone.session("PLAYING")
    phone.adb("shell", "input", "keyevent", "KEYCODE_MEDIA_PAUSE")
    phone.press("Library")
    phone.find("A/B")
    if any(n["text"] == "Next beat" for n in phone.screen()):
        raise AssertionError("Play imported unrelated songs")
    phone.press("Browse Jellyfin")
    phone.press("Jellyfin menu, Record")
    phone.press("Albums")
    phone.press("Add to Library")
    phone.press("Cancel")
    for choice in ("Add", "Replace all"):
        phone.press("Add to Library")
        phone.press(choice)
        phone.find("A/B")
        phone.find("Next beat")
        phone.press("Browse Jellyfin")
    phone.press("Open Record")
    phone.press("Play A/B")
    time.sleep(2)
    phone.adb("shell", "input", "keyevent", "HOME")
    time.sleep(2)
    phone.session("PLAYING")
    phone.adb("shell", "input", "keyevent", "KEYCODE_MEDIA_PAUSE")
    phone.adb("shell", "am", "start", "-n", "com.resolibre/.MainActivity")
    phone.find("120 BPM")
    phone.find("FLAC")
    if phone.find("Mix")["selected"] != "true":
        phone.press("Mix")
    if phone.find("Shuffle")["selected"] == "true":
        phone.press("Shuffle")
    phone.press("Library")
    phone.find("A/B")
    phone.find("Next beat")
    for title in ("A/B", "Next beat"):
        if sum(node["text"] == title for node in phone.screen()) != 1:
            raise AssertionError("Repeated Library song")
    phone.press("Next beat", hold=True)
    phone.press("Analyze")
    time.sleep(2)
    phone.press("A/B")
    # Promotion must retain the seconds already heard on the overlapping second deck.
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        status = phone.adb("shell", "dumpsys", "media_session")
        session = status.partition("package=com.resolibre")[2].split("package=")[0]
        if "Next beat" in session:
            position = re.search(r"state=PlaybackState .*?position=(\d+)", session)
            if not position or int(position[1]) < 2000:
                raise AssertionError("Second song started without overlap")
            break
        time.sleep(0.25)
    else:
        raise AssertionError("No handover to the second song")
    time.sleep(1)
    phone.adb("shell", "input", "keyevent", "KEYCODE_MEDIA_PAUSE")
    phone.find("120 BPM")
    if server.logins != 2 or server.visits != {"album"} or server.reads < 4 or server.unexpected:
        raise AssertionError("Unexpected Jellyfin access")


def main():
    """Restrict installation-independent checks to the named disposable AVD."""
    parser = argparse.ArgumentParser()
    parser.add_argument("serial")
    phone = Emulator(parser.parse_args().serial)
    with ThreadingHTTPServer(("127.0.0.1", 0), AndroidPeer) as server, tempfile.TemporaryDirectory() as temp:
        path = Path(temp) / "fixture.flac"
        signal = (r"aevalsrc=if(between(t\,2\,18)*lt(mod(t\,0.5)\,0.05)"
                  r"\,sin(2*PI*440*t)*0.4\,0):s=44100:d=20")
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", signal, "-ac", "2", str(path)],
                       check=True, timeout=15)
        server.audio = path.read_bytes()
        server.reads = 0
        server.login = {"Username": "listener", "Pw": "fixture"}
        server.logins = 0
        server.unexpected = False
        server.token = "fixture"
        server.case = "catalog"
        server.visits = set()
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            journey(phone, server)
        finally:
            server.shutdown()
            phone.adb("shell", "am", "force-stop", "com.resolibre")
    print("Android Jellyfin login, Library, analysis, BPM, Mix and background playback passed")


if __name__ == "__main__":
    main()
