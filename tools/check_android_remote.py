"""Check the real Android media session against an isolated, synthetic desktop endpoint."""

import argparse
import json
import os
import re
import select
import subprocess
import time
import xml.etree.ElementTree as ET

from check_android import Emulator


def fixture():
    """Build the ignored peer fixture and locate its actual Cargo executable."""
    command = ["cargo", "test", "--locked", "-p", "resolibre-link", "--test",
               "android", "--no-run", "--message-format=json"]
    messages = subprocess.check_output(command, text=True, timeout=300)
    return next(m["executable"] for m in map(json.loads, messages.splitlines())
                if m.get("executable"))


def event(peer, prefix):
    """Use a private pipe, never print the comparison value or peer data."""
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        if not select.select([peer.stdout], [], [], 1)[0]:
            continue
        line = peer.stdout.readline().strip()
        if line.startswith(prefix):
            return line[len(prefix):]
        if peer.poll() is not None:
            break
    raise AssertionError("Desktop did not confirm the requested event")


def notification_controls(emu):
    """Read the real System UI card while the test clock is paused and Android can idle."""
    emu.adb("shell", "cmd", "statusbar", "expand-notifications")
    time.sleep(1)
    raw = emu.adb("exec-out", "uiautomator", "dump", "/dev/tty")
    root = ET.fromstring(raw[raw.index("<hierarchy"):].split("</hierarchy>")[0] + "</hierarchy>")
    for card in root.iter("node"):
        if (card.get("resource-id") == "com.android.systemui:id/qs_media_controls"
                and "Native Test" in card.get("content-desc", "")):
            return {node.get("resource-id").split("/")[-1]:
                    list(map(int, re.findall(r"\d+", node.get("bounds"))))
                    for node in card.iter("node")}
    raise AssertionError("Missing System UI test media card")


def dispatch(emu, peer, bounds, expected):
    """Use actual notification buttons, including pause when the clock is moving."""
    left, top, right, bottom = bounds
    emu.adb("shell", "input", "tap", (left + right) // 2, (top + bottom) // 2)
    if event(peer, "accepted ") != expected:
        raise AssertionError("Wrong remote media action")
    time.sleep(1)


def journey(emu, peer):
    """Compare both screens, select desktop, test background transport and local isolation."""
    code = event(peer, "Compare ")
    if not re.fullmatch(r"[A-F0-9]{4}( [A-F0-9]{4}){2}", code):
        raise AssertionError("Invalid comparison")
    emu.find("Media Lab wants to connect")
    if not any(n.get("text") == code for n in emu.screen()):
        raise AssertionError("Comparison mismatch")
    peer.stdin.write("matched\n")
    peer.stdin.flush()
    emu.press("Confirm")
    time.sleep(2)
    emu.press("Devices")
    emu.press("Media Lab")
    time.sleep(2)
    emu.adb("shell", "input", "keyevent", "KEYCODE_HOME")
    time.sleep(1)
    emu.session("PAUSED")
    if "com.resolibre" not in emu.adb("shell", "cmd", "notification", "list"):
        raise AssertionError("Missing media notification")
    controls = notification_controls(emu)
    print("PASS background media notification and remote title")
    dispatch(emu, peer, controls["actionPlayPause"], "Play(true)")
    emu.session("PLAYING")
    dispatch(emu, peer, controls["actionPlayPause"], "Play(false)")
    emu.session("PAUSED")
    dispatch(emu, peer, controls["actionNext"], "Next")
    dispatch(emu, peer, controls["actionPrev"], "Previous")
    left, top, right, bottom = controls["media_progress_bar"]
    y = (top + bottom) // 2
    emu.adb("shell", "input", "swipe", left + (right-left)//16, y, (left+right)//2, y, 850)
    seek = event(peer, "accepted ")
    if seek not in ("Seek(99)", "Seek(100)", "Seek(101)"):
        raise AssertionError("Wrong remote position: " + seek)
    print("PASS notification pause, next, previous, play and seek reached the desktop")
    emu.adb("shell", "cmd", "statusbar", "collapse")
    emu.adb("shell", "am", "start", "-n", "com.resolibre/.MainActivity")
    emu.press("Library")
    emu.find("Remote song 1234")
    if any(n["text"] == "Remote song 0" for n in emu.screen()):
        raise AssertionError("Library stayed at the first page")
    print("PASS Library scrolled to row 1234")
    emu.press("Jellyfin")
    emu.press("Add to Library")
    if event(peer, "accepted ") != "Service { page: 1, intent: Add }":
        raise AssertionError("Wrong remote import")
    emu.press("Open Test album")
    if event(peer, "accepted ") != "Service { page: 3, intent: Activate(0) }":
        raise AssertionError("Wrong remote album")
    emu.press("Play Test stream")
    if event(peer, "accepted ") != "Service { page: 2, intent: Activate(0) }":
        raise AssertionError("Wrong remote track")
    emu.find("Test stream")
    emu.session("PLAYING")
    print("PASS remote Jellyfin album, track and playback")
    emu.press("Devices")
    emu.press("This phone")
    time.sleep(2)
    if "Test stream" in emu.adb("shell", "dumpsys", "media_session"):
        raise AssertionError("Remote session survived local selection")
    emu.press("Devices")
    emu.press("Forget device")
    print("PASS local selection removed the remote metadata")


def main():
    """Operate only on the dedicated Reso emulator and remove our temporary forward."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--serial", required=True)
    emu = Emulator(parser.parse_args().serial)
    binary = fixture()
    emu.adb("shell", "am", "start", "-S", "-n", "com.resolibre/.MainActivity")
    time.sleep(4)
    emu.adb("forward", "--no-rebind", "tcp:43188", "tcp:43188")
    try:
        with subprocess.Popen([binary, "--ignored", "--nocapture", "--exact", "android_controls"],
                              env={**os.environ, "RESOLIBRE_TEST_ROLE": "avd"},
                              text=True, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as peer:
            try:
                journey(emu, peer)
            finally:
                emu.adb("shell", "cmd", "statusbar", "collapse")
                peer.terminate()
    finally:
        emu.adb("forward", "--remove", "tcp:43188")


if __name__ == "__main__":
    main()
