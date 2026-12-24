"""Read-only Jellyfin music libraries inside the private network helper."""

import http.client
import ipaddress
import re
import secrets
import ssl
import time
import unicodedata
from urllib.parse import urlencode


def jellyfin_id(value):
    """Allow only GUIDs in API paths, never a URL supplied by the server."""
    if not re.fullmatch(r"[a-fA-F0-9]{32}", value):
        raise ValueError
    return value.lower()


def jellyfin_label(item):
    """Keep human names separate from the ID and fit one literal UTF-8 component."""
    name = item["Name"]
    if not isinstance(name, str):
        raise ValueError
    if item["Type"] == "Audio":
        artists = item.get("Artists")
        if artists:
            name = artists[0] + " — " + name
        number = item.get("IndexNumber")
        if isinstance(number, int) and 0 < number < 10000:
            name = f"{number:02} · {name}"
    safe = "".join(" " if char in "/\\:?#*%" or unicodedata.category(char) in ("Cc", "Cf")
                   else char for char in name[:210])
    return safe.encode()[:200].decode(errors="ignore").strip(" .") or "Untitled"


class LocalHTTP(http.client.HTTPConnection):
    """Plain HTTP is an explicit choice restricted to LAN or loopback peers."""

    def connect(self):
        """Check the connected peer before sending any bytes, including on reconnect."""
        super().connect()
        peer = ipaddress.ip_address(self.sock.getpeername()[0])
        allowed = ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "fc00::/7")
        if not peer.is_loopback and not any(peer in ipaddress.ip_network(net) for net in allowed):
            self.close()
            raise PermissionError


class CatalogFailure(Exception):
    """Only fixed failure categories may cross the private reader channel."""


class ApiStatus(Exception):
    """Keep HTTP failures separate from socket errors. Never retain response bodies."""


class Jellyfin:
    """One verified origin, one account and one independent stream cursor."""

    def __init__(self, scheme, host, port, path, user, password, session, mode):
        """Authenticate once on Connect and share only this login's session with readers."""
        if scheme == "jellyfin+http":
            self.client = LocalHTTP(host, port, timeout=5)
        else:
            self.client = http.client.HTTPSConnection(host, port, timeout=5,
                                                      context=ssl.create_default_context())
        device = session[:32] if session else secrets.token_hex(16)
        self.auth = ('MediaBrowser Client="ReSolibre", Device="Desktop", '
                     f'DeviceId="{jellyfin_id(device)}", Version="0.1.0"')
        if session:
            token = session[32:]
        else:
            login = self.api("/Users/AuthenticateByName", {"Username": user, "Pw": password})
            token = login["AccessToken"]
        if not re.fullmatch(r"[a-zA-Z0-9._~-]{1,512}", token):
            raise ValueError
        self.auth += f', Token="{token}"'
        self.path = path
        self.stream = None
        if mode == "play":
            item = self.item_id(path.rsplit(".", 1)[0])
            self.endpoint = f"/Audio/{item}/stream?static=true"
            self.open_range(0)
        elif mode in ("list", "tree"):
            packet = (device + token).encode()
            sys.stdout.buffer.write(struct.pack(">H", len(packet)) + packet)
            sys.stdout.buffer.flush()

    def api(self, endpoint, data=None):
        """Reject redirects and bound each JSON response before decoding."""
        headers = {"Authorization": self.auth, "Accept": "application/json"}
        body = None
        if data is not None:
            headers["Content-Type"] = "application/json"
            body = json.dumps(data).encode()
        self.client.request("POST" if body else "GET", endpoint, body, headers)
        with self.client.getresponse() as response:
            if response.status != 200:
                raise ApiStatus(response.status, response.getheader("Retry-After"))
            if response.headers.get_content_type() != "application/json":
                raise ValueError
            limit = 2 << 20
            payload = response.read(limit + 1)
            if len(payload) > limit:
                raise CatalogFailure(b"!size")
            if response.length:
                raise http.client.IncompleteRead(b"")
            return json.loads(payload)

    def item_id(self, path):
        """Extract only the final validated item ID, ignoring display labels."""
        return jellyfin_id(path.rsplit(" [", 1)[1].removesuffix("]"))

    def list_folder(self, path, visit):
        """Discover only music views. Catalog queries own all navigation inside them."""
        if path:
            raise ValueError
        views = self.api("/UserViews")["Items"]
        if not isinstance(views, list) or len(views) > 1024:
            raise ValueError
        for view in views:
            if view.get("CollectionType") == "music":
                identifier = jellyfin_id(view["Id"])
                visit(f"{jellyfin_label(view)} [{identifier}]", True)

    def open_range(self, offset):
        """Validate the actual byte interval before exposing any original audio."""
        if self.stream:
            self.stream.close()
            self.client.close()
        headers = {"Authorization": self.auth, "Range": f"bytes={offset}-"}
        self.client.request("GET", self.endpoint, headers=headers)
        response = self.client.getresponse()
        interval = re.fullmatch(r"bytes (\d+)-(\d+)/(\d+)", response.getheader("Content-Range", ""))
        if response.status != 206 or not interval or response.getheader("Content-Encoding"):
            raise OSError
        start, end, size = map(int, interval.groups())
        if (start != offset or end != size - 1 or response.length != size - start
                or size != getattr(self, "size", size)):
            raise OSError
        stamp = response.getheader("ETag"), response.getheader("Last-Modified")
        if stamp != getattr(self, "stamp", stamp):
            raise OSError
        self.size = size
        self.stamp = stamp
        self.offset = start
        self.stream = response

    def read(self, offset, count):
        """Keep sequential playback on one response and reopen only on seeks."""
        if self.offset != offset:
            self.open_range(offset)
        block = self.stream.read(count)
        if len(block) != count:
            raise OSError
        self.offset += count
        return block

    def strong_tag(self):
        """Use a bounded strong validator for matching independent audio reads."""
        tag = self.stamp[0] or ""
        return tag if re.fullmatch(r'"[!#-~]{1,256}"', tag) else None

    def verify_snapshot(self):
        """Verify either a freshly opened stamped cache hit or a complete sequential copy."""
        if self.offset == 0 and self.strong_tag():
            return
        if self.offset != self.size or self.stream.length != 0:
            raise OSError

    def close(self):
        """Release the body and TLS connection without invalidating sibling readers."""
        if self.stream:
            self.stream.close()
        self.client.close()

    def catalog_page(self, section, argument, offset, limit):
        """Apply the same validated filters and pagination rules to browsing and imports."""
        endpoint, filters = self.catalog_query(section, argument)
        filters.update(StartIndex=offset, Limit=limit, EnableTotalRecordCount="true",
                       EnableUserData="false", EnableImageTypes="Primary")
        if section == "album_batch":
            filters["EnableImages"] = "false"
        page = self.api(endpoint + "?" + urlencode(filters))
        total = page["TotalRecordCount"]
        items = page["Items"]
        if (type(total) is not int or not 0 <= total <= 10000000
                or not isinstance(items, list) or len(items) > limit
                or (offset < total and not items) or (items and offset + len(items) > total)):
            raise ValueError

        return total, items

    def catalog(self, request):
        """Only interactive browsing requests artwork."""
        if len(request) == 5 and request[4] == "import":
            section, argument, expected, limit, _ = request
            try:
                self.import_catalog(section, argument, expected, limit)
            except MemoryError:
                write_frame(b"!memory")
            except CatalogFailure as failure:
                write_frame(failure.args[0])
            except (KeyError, TypeError, ValueError, IndexError, AttributeError):
                write_frame(b"!invalid")
            except (OSError, http.client.HTTPException):
                write_frame(b"!connection")
            return
        total, items = self.catalog_page(*request)
        rows = [catalog_row(item) for item in items]
        write_frame(json.dumps([total, rows], ensure_ascii=False).encode())
        for item in items:
            write_frame(self.thumbnail(item))

    def import_catalog(self, section, argument, expected, limit):
        """Walk the displayed query from zero, keeping first occurrences across all results."""
        CatalogImport(self, limit).visit(section, argument, expected)
        # Only a complete walk commits. EOF, timeout or malformed pages discard the entire batch.
        write_frame(b"")

    def catalog_query(self, section, argument):
        """Map fixed commands to user-scoped music API queries. Never follow server URLs."""
        if section == "playlist":
            return f"/Playlists/{jellyfin_id(argument)}/Items", {}
        if section == "playlists":
            return "/Items", dict(IncludeItemTypes="Playlist", Recursive="true",
                                  MediaTypes="Audio", SortBy="SortName")
        query = dict(ParentId=self.item_id(self.path), Recursive="true", SortBy="SortName")
        if section == "artists":
            return "/Artists", query
        if section in ("albums", "artist"):
            query["IncludeItemTypes"] = "MusicAlbum"
            if section == "artist":
                query["ArtistIds"] = jellyfin_id(argument)
        elif section in ("songs", "album", "album_batch", "recent"):
            query["IncludeItemTypes"] = "Audio"
            if section in ("album", "album_batch"):
                query["SortBy"] = "ParentIndexNumber,IndexNumber,SortName"
                if section == "album":
                    query["ParentId"] = jellyfin_id(argument)
                else:
                    query["AlbumIds"] = ",".join(jellyfin_id(item) for item in argument)
            elif section == "recent":
                query.update(SortBy="DateCreated,SortName", SortOrder="Descending,Ascending")
        elif section in ("favorites", "search"):
            query["IncludeItemTypes"] = "Audio,MusicAlbum,MusicArtist"
            if section == "favorites":
                query["IsFavorite"] = "true"
            else:
                query["SearchTerm"] = argument
        else:
            raise ValueError
        return "/Items", query

    def thumbnail(self, item):
        """An absent or invalid cover never prevents listening to a catalog entry."""
        try:
            if (item.get("ImageTags") or {}).get("Primary"):
                image_id = item["Id"]
            elif item.get("AlbumPrimaryImageTag"):
                image_id = item["AlbumId"]
            else:
                return b""
            path = f"/Items/{jellyfin_id(image_id)}/Images/Primary?format=Png&maxWidth=160&maxHeight=160"
            self.client.request("GET", path, headers={"Authorization": self.auth})
            with self.client.getresponse() as response:
                if response.status == 200 and response.headers.get_content_type() == "image/png":
                    data = response.read(262145)
                    if len(data) <= 262144 and not response.length:
                        return data
        except (OSError, http.client.HTTPException, KeyError, TypeError, ValueError):
            pass
        self.client.close()
        return b""


def write_frame(payload):
    """Flush each result so the UI can show metadata before artwork arrives."""
    sys.stdout.buffer.write(struct.pack(">I", len(payload)) + payload)
    sys.stdout.buffer.flush()


def catalog_text(value):
    """Keep punctuation in display metadata but exclude controls and directional overrides."""
    if not isinstance(value, str):
        raise ValueError
    return "".join(" " if unicodedata.category(char) in ("Cc", "Cf") else char
                   for char in value[:160]).strip()


def catalog_row(item):
    """Separate service identity, display metadata and the validated playback reference."""
    kind = item["Type"]
    identifier = jellyfin_id(item["Id"])
    title = catalog_text(item["Name"]) or "Untitled"
    artists = item.get("Artists") or []
    artist = item.get("AlbumArtist") or (artists[0] if artists else "")
    details = [catalog_text(artist)]
    reference = ""
    if kind == "Audio":
        details.append(catalog_text(item.get("Album") or ""))
        container = item.get("Container") or ""
        if re.fullmatch("[a-zA-Z0-9]{1,12}", container):
            reference = f"{jellyfin_label(item)} [{identifier}].{container.lower()}"
    elif kind == "MusicAlbum" and type(item.get("ProductionYear")) is int:
        details.append(str(item["ProductionYear"]))
    ticks = item.get("RunTimeTicks")
    seconds = ticks // 10000000 if type(ticks) is int and 0 < ticks < 10**15 else 0
    return kind, identifier, title, " · ".join(filter(None, details)), seconds, reference


class CatalogImport:
    """One bounded traversal on the original authenticated music view."""

    def __init__(self, client, limit):
        """Share budgets and first-occurrence tracking across every page and child."""
        self.client = client
        self.limit = limit
        self.visited = set()
        self.songs = set()
        self.requests = 0
        self.scanned = 0
        self.batch_supported = True

    def read_page(self, kind, value, offset):
        """Retry only idempotent reads, at the same offset and without replaying login."""
        limit = self.limit
        for attempt in range(3):
            self.requests += 1
            if self.requests > 12000:
                raise CatalogFailure(b"!limit")
            # A heartbeat keeps the reader responsive while buffering an ordered album group.
            write_frame(b"[]")
            delay = 0.25
            try:
                return self.client.catalog_page(kind, value, offset, limit)
            except ApiStatus as failure:
                status, retry_after = failure.args
                if status in (401, 403):
                    raise CatalogFailure(b"!access")
                if kind == "album_batch" and status in (400, 414):
                    raise
                if status not in (429, 500, 502, 503, 504) or attempt == 2:
                    raise CatalogFailure(b"!busy" if status == 429 else b"!server")
                if retry_after:
                    if not re.fullmatch("[0-9]{1,2}", retry_after) or int(retry_after) > 30:
                        raise CatalogFailure(b"!busy")
                    delay = int(retry_after)
            except CatalogFailure as failure:
                if failure.args[0] != b"!size" or attempt == 2:
                    raise
                limit = max(1, limit // 5)
                delay = 0
            except (ConnectionError, TimeoutError, http.client.IncompleteRead, ssl.SSLEOFError):
                if attempt == 2:
                    raise CatalogFailure(b"!connection")
            self.client.close()
            # Respect a short Retry-After without exceeding the parent frame timeout.
            while delay > 0:
                write_frame(b"[]")
                interval = min(delay, 5)
                time.sleep(interval)
                delay -= interval

    def pages(self, kind, value, expected=None):
        """Advance by actual page length, rejecting changes before committing any songs."""
        offset = 0
        while True:
            total, items = self.read_page(kind, value, offset)
            if expected is not None and total != expected:
                raise CatalogFailure(b"!changed")
            expected = total
            self.scanned += len(items)
            if self.scanned > 200000:
                raise CatalogFailure(b"!limit")
            yield items
            offset += len(items)
            if offset >= total:
                return

    def emit(self, tracks):
        """Publish only first occurrences, in bounded frames, after restoring album order."""
        names = []
        for identifier, name in tracks:
            if name and identifier not in self.songs:
                self.songs.add(identifier)
                names.append(name)
                if len(names) == self.limit:
                    write_frame(json.dumps(names, ensure_ascii=False).encode())
                    names.clear()
        if names:
            write_frame(json.dumps(names, ensure_ascii=False).encode())

    def grouped_albums(self, albums):
        """Read several albums at once. Ignore the entire batch if the filter was ignored."""
        groups = {identifier: [] for identifier in albums}
        buffered = 0
        try:
            for items in self.pages("album_batch", albums):
                for item in items:
                    album = item.get("AlbumId")
                    if item["Type"] != "Audio" or not album:
                        return None
                    album = jellyfin_id(album)
                    if album not in groups:
                        return None
                    buffered += 1
                    if buffered > 5000:
                        return None
                    groups[album].append((jellyfin_id(item["Id"]), catalog_row(item)[-1]))
        except ApiStatus:
            # Older servers and proxies may reject the multi-ID query.
            self.client.close()
            return None
        return groups

    def albums(self, items):
        """Restore the Albums view order, with individual reads for unsupported queries."""
        ids = []
        for item in items:
            identifier = jellyfin_id(item["Id"])
            if ("album", identifier) not in self.visited:
                self.visited.add(("album", identifier))
                ids.append(identifier)
        for start in range(0, len(ids), 32):
            albums = ids[start:start + 32]
            groups = None
            if self.batch_supported and len(albums) > 1:
                groups = self.grouped_albums(albums)
                if not groups or not any(groups.values()):
                    self.batch_supported = False
            for identifier in albums:
                if groups and groups[identifier]:
                    self.emit(groups[identifier])
                else:
                    self.visit("album", identifier)

    def visit(self, kind, value, expected=None):
        """Follow only supported collection levels, never endpoints from a server response."""
        children = {"MusicArtist": "artist", "MusicAlbum": "album", "Playlist": "playlist"}
        for items in self.pages(kind, value, expected):
            if kind in ("albums", "artist") and all(item["Type"] == "MusicAlbum" for item in items):
                self.albums(items)
                continue
            tracks = []
            for item in items:
                item_type = item["Type"]
                identifier = jellyfin_id(item["Id"])
                if item_type == "Audio":
                    tracks.append((identifier, catalog_row(item)[-1]))
                elif item_type in children:
                    child = children[item_type]
                    if kind in ("album", "playlist") or (kind == "artist" and child != "album"):
                        raise ValueError
                    if (child, identifier) in self.visited:
                        continue
                    self.visited.add((child, identifier))
                    self.emit(tracks)
                    tracks.clear()
                    self.visit(child, identifier)
            self.emit(tracks)
