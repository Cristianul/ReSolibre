#!/usr/bin/env python3
"""Exercise the actual Jellyfin reader and libmpv against disposable HTTP and TLS peers."""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import base64
import json
from pathlib import Path
import runpy
import secrets
import ssl
import subprocess
import tempfile
import threading
import time
from unittest.mock import Mock, patch
from urllib.parse import parse_qs, urlsplit
import wave

from check_network_playback import ROOT, HOST, build_worker, require, run, write_tones


class Peer(BaseHTTPRequestHandler):
    """Serve only fixture views, two equally named tracks and static byte ranges."""

    def log_message(self, *args):
        """Keep private request data out of test output."""

    def reply(self, body, status=200):
        """Send a bounded JSON fixture without echoing any credential."""
        payload = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_POST(self):
        """Allow only the expected login with body credentials."""
        server = self.server
        server.logins += 1
        data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if self.path != "/Users/AuthenticateByName" or data != server.login:
            self.reply({}, 401)
            return
        if server.case in ("cancel_login", "timeout"):
            time.sleep(6)
            return
        if server.case == "denied":
            self.reply({}, 401)
            return
        self.reply({"AccessToken": server.token})

    def do_GET(self):
        """Enforce header authentication and simulate hostile and truncated responses."""
        server = self.server
        if f'Token="{server.token}"' not in self.headers.get("Authorization", ""):
            self.reply({}, 401)
            return
        if self.path == "/UserViews":
            if server.case == "redirect":
                self.send_response(302)
                self.send_header("Location", "/unexpected")
                self.end_headers()
                return
            if server.case == "large":
                try:
                    self.reply("x" * (2 << 20))
                except ConnectionError:
                    pass  # The bounded client may close before the final byte.
                return
            view = {"Type": "CollectionFolder", "IsFolder": True, "Name": "Muzică",
                    "Id": "../bad" if server.case == "invalid" else "a" * 32}
            self.reply({"Items": [dict(view, CollectionType="movies"), dict(view, CollectionType="music")]})
            return
        url = urlsplit(self.path)
        if server.case == "catalog" and not url.path.startswith("/Audio/"):
            self.catalog(url)
            return
        if url.path == "/Items":
            query = parse_qs(url.query)
            index = int(query["StartIndex"][0])
            if query["ParentId"] == ["a" * 32] and query.get("IncludeItemTypes") == ["Audio"] and index == 0:
                item = {"Name": "A/B", "Type": "Audio", "Container": "wav", "Artists": ["Artist"]}
                tracks = [dict(item, Id=str(number) * 32) for number in (1, 2)]
                self.reply({"Items": tracks, "TotalRecordCount": 2})
                return
        if self.path in ["/Audio/" + i * 32 + "/stream?static=true" for i in ("1", "2")]:
            server.streams += 1
            start = int(self.headers["Range"][6:-1])
            size = len(server.audio)
            self.send_response(206)
            first = start + 1 if server.case == "bad_range" else start
            if server.case == "service_queue":
                self.send_header("ETag", '"recording-v1"')
            self.send_header("Content-Range", f"bytes {first}-{size-1}/{size}")
            self.send_header("Content-Length", str(size - start))
            self.end_headers()
            try:
                self.wfile.write(memoryview(server.audio)[start:])
            except (ConnectionError, ssl.SSLError):
                pass  # Seek and Stop release the previous response.
            return
        server.unexpected = True
        self.reply({}, 404)


    def catalog(self, url):
        """Model album art, discography, repeated playlist entries and server search."""
        params = parse_qs(url.query)
        if url.path == "/Items/" + "c" * 32 + "/Images/Primary":
            png = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")
            self.send_response(200)
            self.send_header("Content-Type", "image/png")
            self.send_header("Content-Length", str(len(png)))
            self.end_headers()
            self.wfile.write(png)
            return
        if params.get("Limit") not in (["12"], ["100"]) or params.get("Recursive") == ["false"]:
            self.server.unexpected = True
            self.reply({}, 400)
            return
        song = dict(Name="A/B", Artists=["Artist"], Album="Record", Type="Audio",
                    Id="1" * 32, Container="wav", RunTimeTicks=1870000000)
        kind = params.get("IncludeItemTypes")
        if url.path == "/Artists":
            items = [dict(Name="Artist", Type="MusicArtist", Id="b" * 32)]
        elif url.path == "/Playlists/" + "d" * 32 + "/Items":
            items = [song, song]
        elif url.path != "/Items":
            self.server.unexpected = True
            self.reply({}, 404)
            return
        elif kind == ["MusicAlbum"]:
            if params.get("ArtistIds") == ["b" * 32]:
                self.server.visits.add("discography")
            items = [dict(Name="Record", AlbumArtist="Artist", Type="MusicAlbum",
                          Id="c" * 32, ImageTags={"Primary": "art"})]
            if hasattr(self.server, "batches") and "ArtistIds" not in params:
                items.extend(dict(Name="More", Type="MusicAlbum", Id=f"{i:032x}") for i in range(102))
        elif "AlbumIds" in params:
            albums = params["AlbumIds"][0].split(",")
            if (not 2 <= len(albums) <= 32 or params.get("ParentId") != ["a" * 32]
                    or params.get("EnableImages") != ["false"]):
                self.server.unexpected = True
                self.reply({}, 400)
                return
            self.server.batches += 1
            if self.server.batches == 6:
                # Close mid-import before headers. Retry this page on a new socket.
                self.close_connection = True
                return
            # Exercise the isolated reader with a large, valid JSON page and Unicode tags.
            # Non-BMP text expands Python's decoded strings even below the wire limit.
            extra = "🎵" + "x" * 14000
            items = [dict(song, AlbumId=album, Overview=extra, Id=f"{int(album[-8:], 16) * 10 + index:032x}")
                     for index in range(10) for album in reversed(albums)]
        elif kind == ["Playlist"]:
            items = [dict(Name="Repeated", Type="Playlist", Id="d" * 32)]
        elif params.get("ParentId") == ["c" * 32]:
            self.server.visits.add("album")
            items = [song, dict(song, Id="2" * 32)]
        elif params.get("SearchTerm") == ["A & B/音楽"]:
            self.server.visits.add("search")
            items = [song, dict(Name="Artist", Type="MusicArtist", Id="b" * 32),
                     dict(Name="Record", Type="MusicAlbum", Id="c" * 32)]
        elif params.get("SearchTerm") == ["changed"]:
            items = [dict(song, Id=f"{i:032x}") for i in range(101)]
            if params["StartIndex"] == ["100"]:
                items.append(song)
        elif params.get("IsFavorite") == ["true"]:
            self.server.visits.add("favorites")
            items = [song]
        elif params.get("SortBy") == ["DateCreated,SortName"]:
            self.server.visits.add("recent")
            items = [song]
        elif kind == ["Audio"]:
            items = [dict(song, Id=f"{i:032x}") for i in range(103)]
        else:
            self.server.unexpected = True
            self.reply({}, 400)
            return
        start = int(params["StartIndex"][0])
        self.reply({"Items": items[start:start + int(params["Limit"][0])], "TotalRecordCount": len(items)})


def check_catalog(server, directory, password):
    """Drive the compiled service window through the production login and reader."""
    build = subprocess.run(["cargo", "test", "--offline", "--locked", "-p", "resolibre-desktop",
                            "--no-run", "--message-format=json"], capture_output=True,
                           cwd=ROOT, timeout=300, check=True)
    binary, = [item["executable"] for item in map(json.loads, build.stdout.splitlines())
               if item.get("executable") and item["profile"]["test"]]
    server.case = "catalog"
    server.logins = 0
    server.visits = set()
    server.batches = 0
    cold = subprocess.run([binary, "--ignored", "--exact", "picker::music::automatic::tests::saved_catalog"],
                          input=json.dumps([server.server_port, password]).encode(),
                          cwd=directory, capture_output=True, timeout=30)
    require(cold.returncode == 0 and b"1 passed" in cold.stdout, "Saved Jellyfin catalog failed")
    require(server.logins == 1 and not server.unexpected, "unexpected saved login request")
    server.logins = 0
    result = subprocess.run([binary, "--ignored", "--exact", "picker::music::service::tests::api_journey"],
                            input=json.dumps([server.server_port, password]).encode(),
                            cwd=directory, capture_output=True, timeout=30)
    require(result.returncode == 0 and b"1 passed" in result.stdout, "Jellyfin UI journey failed")
    require(server.visits == {"discography", "album", "search", "favorites", "recent"},
            "missing catalog request")
    require(server.logins == 1 and not server.unexpected, "unexpected catalog request")
    require(server.batches == 15, "missing or excessive batched album requests")



def check(binary, directory, cert):
    """Run each transport independently with fresh credentials and one session per journey."""
    with ThreadingHTTPServer((HOST, 0), Peer) as server:
        scheme = "jellyfin+http"
        if cert:
            scheme = "jellyfin"
            context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            context.load_cert_chain(cert, cert.with_suffix(".key"))
            server.socket = context.wrap_socket(server.socket, server_side=True)
        password = secrets.token_hex(16)
        server.login = {"Username": "listener", "Pw": password}
        server.token = secrets.token_hex(16)
        server.unexpected = False
        server.streams = 0
        worker = threading.Thread(target=server.serve_forever, daemon=True)
        worker.start()
        try:
            if not cert:
                check_catalog(server, directory, password)
            if cert:
                run(binary, directory, "reject", scheme, server.server_port, "", password)
            cases = ["buffered_edges", "large_edges", "preview_edges", "service_queue", "denied", "redirect", "large", "invalid", "cancel_login", "bad_range", "journey", "capture"]
            if not cert:
                cases.append("timeout")
            for case in cases:
                server.case = case
                server.logins = 0
                server.streams = 0
                server.audio = (directory / ("long.wav" if case == "journey" else "local.wav")).read_bytes()
                if case == "service_queue":
                    server.audio = (directory / "beat.wav").read_bytes()
                if case in ("buffered_edges", "preview_edges"):
                    server.audio = (directory / "silence.wav").read_bytes()
                if case == "large_edges":
                    server.audio = (directory / "large_edges.flac").read_bytes()
                    require((48 << 20) < len(server.audio) <= (96 << 20), "wrong large edge fixture size")
                test = {"buffered_edges": "buffered_edges", "large_edges": "large_edges", "preview_edges": "preview_edges", "service_queue": "service_queue", "bad_range": "failure", "journey": "journey", "capture": "capture",
                        "cancel_login": "cancel_login"}.get(case, "reject")
                run(binary, directory, test, scheme, server.server_port, "", password, cert)
                require(server.logins == 1 and not server.unexpected, "unexpected Jellyfin request")
                if case in ("journey", "preview_edges"):
                    require(server.streams == 1, "buffered seek reopened the stream")
        finally:
            server.shutdown()
            worker.join()


def check_large_playlist():
    """Verify order, short pages, cross-page repeats and hostile recursion without media I/O."""
    reader = ROOT / "crates/resolibre-audio/src/network/jellyfin.py"
    adapter = runpy.run_path(str(reader))["Jellyfin"]
    catalog = adapter.__new__(adapter)
    tracks = []
    for index in reversed(range(5000)):
        track = dict(Name="Song", Type="Audio", Container="wav", Id=f"{index:032x}")
        tracks.extend([track, track])

    def page(kind, value, offset, limit):
        """Return fewer items than requested and repeat each song across odd page boundaries."""
        require(kind == "playlist" and limit == 100, "unexpected import operation")
        return len(tracks), tracks[offset:offset + 77]

    catalog.catalog_page = page
    frames = []
    with patch.dict(adapter.import_catalog.__globals__, {"json": json, "write_frame": frames.append}):
        catalog.import_catalog("playlist", "1" * 32, len(tracks), 100)
        require(frames.pop() == b"", "missing import completion")
        names = [name for frame in frames for name in json.loads(frame)]
        require(names == [f"Song [{i:032x}].wav" for i in reversed(range(5000))],
                "wrong playlist order or repeated song")
        frames.clear()
        tracks[-1] = dict(Type="Playlist", Id="1" * 32)
        try:
            catalog.import_catalog("playlist", "1" * 32, len(tracks), 100)
        except ValueError:
            require(b"" not in frames, "partial playlist accepted")
        else:
            raise AssertionError("recursive playlist accepted")


def check_album_order_and_failures():
    """Preserve server ordering despite interleaving, unsupported filters and bad pages."""
    adapter = runpy.run_path(str(ROOT / "crates/resolibre-audio/src/network/jellyfin.py"))
    service = adapter["Jellyfin"]
    status = adapter["ApiStatus"]
    albums = [dict(Type="MusicAlbum", Id=digit * 32) for digit in "ab"]
    tracks = [dict(Name=f"Track {i}", Type="Audio", Id=str(i) * 32, Container="wav",
                   AlbumId=albums[i // 2]["Id"]) for i in range(4)]
    expected = [f"Track {i} [{i * 32}].wav" for i in "0123"]
    for case in ("interleaved", "ignored", "unsupported", "busy", "denied", "lost", "large", "memory"):
        catalog = service.__new__(service)
        catalog.close = Mock()
        responses = [(2, albums)]
        if case == "interleaved":
            responses.extend([(4, [tracks[2], tracks[0]]), (4, [tracks[3], tracks[1]])])
        elif case in ("ignored", "unsupported"):
            responses.append(status(400, None) if case == "unsupported" else
                             (1, [dict(tracks[0], AlbumId="f" * 32, Id="9" * 32)]))
            responses.extend([(2, tracks[:2]), (2, tracks[2:])])
        elif case == "busy":
            responses.extend([status(429, "12"), (4, tracks)])
        elif case == "denied":
            responses.append(status(403, None))
        elif case == "memory":
            responses.append(MemoryError())
        elif case == "large":
            responses.extend([adapter["CatalogFailure"](b"!size"), (4, tracks)])
        else:
            responses.extend([ConnectionResetError()] * 3)
        catalog.catalog_page = Mock(side_effect=responses)
        frames = []
        clock = Mock()
        with patch.dict(service.catalog.__globals__, {"json": json, "time": clock, "write_frame": frames.append}):
            catalog.catalog(["albums", "", 2, 100, "import"])
        if case == "busy":
            require([call.args[0] for call in clock.sleep.call_args_list] == [5, 5, 2],
                    "ignored retry delay")
        require(catalog.catalog_page.call_count == len(responses), "wrong retry count")
        last = frames.pop()
        failures = {"denied": b"!access", "lost": b"!connection", "memory": b"!memory"}
        if case in failures:
            require(last == failures[case], "wrong failure category")
            require(b"" not in frames, "partial album import")
        else:
            require(last == b"", "album import failed")
            require([name for frame in frames for name in json.loads(frame)] == expected,
                    "album order or scope changed")
        if case == "large":
            require(catalog.catalog_page.call_args.args[-1] == 20, "oversize page not reduced")


def check_http_scope():
    """Reject public and link-local peers before sending login data, even after DNS resolution."""
    reader = Path(__file__).resolve().parents[1] / "crates/resolibre-audio/src/network/jellyfin.py"
    connection = runpy.run_path(str(reader))["LocalHTTP"]
    for peer in ("203.0.113.1", "169.254.169.254", "2001:db8::1"):
        sock = Mock()
        sock.getpeername.return_value = (peer, 8096)
        with patch("socket.create_connection", return_value=sock):
            client = connection("example.invalid", 8096)
            try:
                client.request("POST", "/Users/AuthenticateByName", b"fixture")
            except PermissionError:
                sock.sendall.assert_not_called()
                sock.close.assert_called_once()
            else:
                raise AssertionError("HTTP outside the LAN")


def main():
    """Generate local tones and a test-only trust root, then verify both transports."""
    check_http_scope()
    check_large_playlist()
    check_album_order_and_failures()
    binary = build_worker()
    with tempfile.TemporaryDirectory() as private:
        directory = Path(private)
        write_tones(directory / "local.wav", 48000, 2)
        with wave.open(str(directory / "local.wav")) as source, wave.open(str(directory / "long.wav"), "wb") as target:
            target.setparams(source.getparams())
            target.writeframes(source.readframes(source.getnframes()) * 40)
        signal = r"aevalsrc=if(lt(mod(t\,0.5)\,0.06)\,sin(2*PI*440*t)*0.4\,0):s=44100:d=12"
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", signal, "-ac", "1",
                        str(directory / "beat.wav")], check=True, timeout=15)
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                        "sine=duration=8,adelay=2000:all=1,apad=pad_dur=2",
                        str(directory / "silence.wav")], check=True, timeout=15)
        # Two independent seeded channels keep this 281-second FLAC above 48 MiB.
        noise = ("anoisesrc=r=48000:d=277:a=0.02:s=1[left];"
                 "anoisesrc=r=48000:d=277:a=0.02:s=2[right];"
                 "[left][right]amerge=inputs=2,adelay=2000:all=1,apad=pad_dur=2")
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", noise,
                        "-sample_fmt", "s32", str(directory / "large_edges.flac")],
                       check=True, timeout=30)
        cert = directory / "test.pem"
        subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
                        "-subj", "/CN=localhost", "-addext", "subjectAltName=IP:127.0.0.1",
                        "-keyout", cert.with_suffix(".key"), "-out", cert], check=True,
                       timeout=15, stderr=subprocess.DEVNULL)
        check(binary, directory, None)
        check(binary, directory, cert)


if __name__ == "__main__":
    main()
