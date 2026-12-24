"""One private source process per stream, metadata probe, analysis or directory request."""

import ctypes as c
import errno
import ftplib
import hashlib
import json
import os
import ssl
import struct
import sys
import time

LIMIT = 64 * 1024


class Stat(c.Structure):
    """libsmb2 7.0.0 smb2_stat_64, including its trailing Windows attributes."""

    _fields_ = [("kind", c.c_uint32), ("links", c.c_uint32), ("inode", c.c_uint64),
                ("size", c.c_uint64), ("times", c.c_uint64 * 8),
                ("attributes", c.c_uint32), ("tag", c.c_uint32)]


class Entry(c.Structure):
    """Borrowed smb2dirent. Copy the name before closing the directory."""

    _fields_ = [("name", c.c_char_p), ("info", Stat)]


class ShareInfo(c.Structure):
    """Borrowed libsmb2 level-one name, resource type and unused comment."""

    _fields_ = [("name", c.c_char_p), ("kind", c.c_uint32), ("remark", c.c_char_p)]


class ShareList(c.Structure):
    """libsmb2 7.0.0 smb2_share_enum_reply with the level-one union member."""

    _fields_ = [("level", c.c_uint32), ("count", c.c_uint32), ("total", c.c_uint32),
                ("entries", c.POINTER(ShareInfo))]


def smb_api():
    """Bind the required ABI exactly before handing any pointers to the library."""
    if os.name == "nt":
        lib = c.CDLL(os.path.join(os.path.dirname(sys.executable), "smb2.dll"))
    else:
        lib = c.CDLL("libsmb2.so.7")
    ptr, text, num = c.c_void_p, c.c_char_p, c.c_int
    functions = {
        "init_context": (ptr,), "destroy_context": (None, ptr),
        "set_sign": (None, ptr, num), "set_seal": (None, ptr, num),
        "set_timeout": (None, ptr, num), "set_authentication": (None, ptr, num),
        "set_domain": (None, ptr, text), "set_password": (None, ptr, text),
        "set_user": (None, ptr, text), "connect_share": (num, ptr, text, text, text),
        "opendir": (ptr, ptr, text), "closedir": (None, ptr, ptr),
        "readdir": (c.POINTER(Entry), ptr, ptr),
        "get_max_read_size": (c.c_uint32, ptr),
        "get_dialect": (c.c_uint16, ptr), "open": (ptr, ptr, text, num),
        "fstat": (num, ptr, ptr, c.POINTER(Stat)), "close": (num, ptr, ptr),
        "pread": (num, ptr, ptr, ptr, c.c_uint32, c.c_uint64),
    }
    for name, (result, *args) in functions.items():
        fn = getattr(lib, "smb2_" + name)
        fn.argtypes = args
        fn.restype = result
    return lib


class Share:
    """Own one context and a read-only handle for this process's lifetime."""

    def __init__(self, scheme, host, port, path, user, password, mode):
        """Require signing for accounts and encryption when smb3 is explicit."""
        lib = self.lib = smb_api()
        ctx = self.ctx = lib.smb2_init_context()
        if not ctx:
            raise OSError
        share, _, file = path.partition("/")
        domain, _, account = user.rpartition("\\")
        login = (account or "Guest").encode()
        lib.smb2_set_timeout(ctx, 5)
        lib.smb2_set_authentication(ctx, 1)
        lib.smb2_set_user(ctx, login)
        lib.smb2_set_domain(ctx, domain.encode())
        lib.smb2_set_password(ctx, password.encode())
        if user:
            lib.smb2_set_sign(ctx, 1)
        if scheme == "smb3":
            lib.smb2_set_seal(ctx, 1)
        server = f"{host}:{port}".encode()
        self.server_root = not path and mode == "list"
        if self.server_root:
            # Only the internal share-list call may access the server's IPC endpoint.
            share = "IPC$"
        if not share or lib.smb2_connect_share(ctx, server, share.encode(), login) < 0:
            raise PermissionError
        if lib.smb2_get_dialect(ctx) not in (0x202, 0x210, 0x300, 0x302, 0x311):
            raise OSError
        self.handle = None
        self.path = file
        if mode != "play":
            return
        self.handle = lib.smb2_open(ctx, file.encode(), os.O_RDONLY)
        if not self.handle:
            raise FileNotFoundError
        self.initial = self.file_facts()
        self.size = self.initial[0]
        self.maximum = lib.smb2_get_max_read_size(ctx)
        if not self.maximum:
            raise OSError

    def file_facts(self):
        """Compare size, identity and write/change times, excluding access time."""
        info = Stat()
        if self.lib.smb2_fstat(self.ctx, self.handle, c.byref(info)) < 0:
            raise OSError
        if info.kind != 0 or info.attributes & 0x410:
            raise OSError
        return info.size, info.inode, info.times[2:6]

    def verify_snapshot(self):
        """Reject a changed SMB handle before handing a complete copy to analysis."""
        if self.initial != self.file_facts():
            raise OSError

    def list_shares(self, visit):
        """Show visible disk shares from the selected server, never printers or IPC."""
        enum = self.lib.smb2_share_enum_sync
        enum.argtypes = [c.c_void_p, c.c_int]
        enum.restype = c.POINTER(ShareList)
        free = self.lib.smb2_free_data
        free.argtypes = [c.c_void_p, c.c_void_p]
        free.restype = None
        reply = enum(self.ctx, 1)
        if not reply:
            raise OSError
        try:
            page = reply.contents
            if (page.level != 1 or page.count > 16384 or page.count != page.total
                    or (page.count and not page.entries)):
                raise OSError
            for index in range(page.count):
                entry = page.entries[index]
                if entry.kind in (0, 0x40000000) and entry.name and not entry.name.endswith(b"$"):
                    visit(entry.name.decode(), True)
        finally:
            free(self.ctx, reply)

    def list_folder(self, path, visit):
        """Keep traversal on this share, excluding links and special files."""
        if self.server_root:
            self.list_shares(visit)
            return
        directory = self.lib.smb2_opendir(self.ctx, path.encode())
        if not directory:
            raise OSError
        try:
            while item := self.lib.smb2_readdir(self.ctx, directory):
                info = item.contents.info
                if info.kind in (0, 1) and not info.attributes & 0x400:
                    visit(item.contents.name.decode(), info.kind == 1)
        finally:
            self.lib.smb2_closedir(self.ctx, directory)

    def read(self, offset, count):
        """Read at an absolute position, allowing a short server reply."""
        count = min(self.maximum, count)
        data = c.create_string_buffer(count)
        size = self.lib.smb2_pread(self.ctx, self.handle, data, count, offset)
        if size in (-errno.EACCES, -errno.EPERM):
            raise PermissionError
        if not 0 < size <= count:
            raise ConnectionError
        return data.raw[:size]

    def discard(self):
        """Drop a failed context without sending another request over the broken connection."""
        if self.ctx:
            self.lib.smb2_destroy_context(self.ctx)
            self.ctx = self.handle = None

    def close(self):
        """Release the handle before its owning context on ordinary shutdown."""
        if self.handle:
            self.lib.smb2_close(self.ctx, self.handle)
        self.discard()


class Transfer:
    """Consume one passive binary FTP transfer, restarting it only on seeks."""

    def __init__(self, scheme, host, port, path, user, password, mode):
        """Plain FTP is anonymous only. Explicit TLS protects both channels."""
        if scheme == "ftps":
            self.client = ftplib.FTP_TLS(context=ssl.create_default_context())
        elif scheme == "ftp" and not user and not password:
            self.client = ftplib.FTP()
        else:
            raise ValueError
        self.client.trust_server_pasv_ipv4_address = False
        self.client.connect(host, port, timeout=5)
        self.client.login(user or "anonymous", password or "anonymous@")
        if scheme == "ftps":
            self.client.prot_p()
        self.client.voidcmd("TYPE I")
        self.path = "/" + path
        if mode == "play":
            self.size = self.client.size(self.path)
        self.stream = None
        self.modified = None
        self.offset = 0

    def list_folder(self, path, visit):
        """Consume MLSD incrementally and never infer types from system-specific LIST."""
        def accept(line):
            """Trust only the explicit file and directory facts."""
            facts, separator, name = line.partition(" ")
            if not separator:
                raise ValueError
            fields = dict(fact.split("=", 1) for fact in facts.lower().split(";") if fact)
            kind = fields.get("type")
            if kind in ("file", "dir"):
                visit(name, kind == "dir")

        self.client.retrlines("MLSD " + path, accept)

    def read(self, offset, count):
        """Stick to the control peer and require REST support for nonzero seeks."""
        if self.stream and self.offset != offset:
            self.stream.close()
            self.stream = None
            try:
                self.client.voidresp()
            except ftplib.error_temp as error:
                if not str(error).startswith("426"):
                    raise
        if not self.stream:
            self.stream = self.client.transfercmd("RETR " + self.path, rest=offset or None)
        data = self.stream.recv(count)
        self.offset = offset + len(data)
        return data

    def modification_time(self):
        """Decline fast reuse when the server does not supply a usable MDTM stamp."""
        try:
            response = self.client.sendcmd("MDTM " + self.path)
        except ftplib.error_perm:
            return None
        stamp = response[4:]
        seconds, dot, fraction = stamp.partition(".")
        if (not response.startswith("213 ") or not stamp.isascii()
                or len(seconds) != 14 or not seconds.isdigit()
                or (dot and (not fraction.isdigit() or len(fraction) > 9))):
            return None
        return stamp

    def verify_snapshot(self):
        """Validate RETR permission even if SIZE and MDTM are visible to other users."""
        if self.stream is None:
            if not self.modified or self.modification_time() != self.modified:
                raise OSError
            self.read(0, 1)
            return
        if self.stream.recv(1):
            raise OSError
        self.stream.close()
        self.stream = None
        self.client.voidresp()
        if self.modified and self.modification_time() != self.modified:
            raise OSError
        if self.client.size(self.path) != self.size:
            raise OSError

    def close(self):
        """Close both sockets without waiting for a remote QUIT acknowledgement."""
        if self.stream:
            self.stream.close()
        self.client.close()


def list_entries(source, recursive, limits):
    """Stream bounded batches. Only a final zero-length header commits the scan."""
    max_entries, max_bytes = limits
    pending = [("", 0)]
    rows = []
    count = total = 0
    output = sys.stdout.buffer
    last_update = time.monotonic()

    def flush():
        """Report even empty progress while walking folders without playable tracks."""
        nonlocal last_update
        payload = json.dumps(rows, ensure_ascii=False).encode()
        output.write(struct.pack(">Q", len(payload)))
        output.write(payload)
        output.flush()
        rows.clear()
        last_update = time.monotonic()

    def append(name, folder):
        """Validate before issuing any new command, including recursive MLSD."""
        nonlocal count, total
        if name in (".", ".."):
            return
        count += 1
        if count > max_entries:
            raise OverflowError
        if (not name or len(name.encode()) > 255 or name.endswith((".", " "))
                or any(c in "/\\:?#*%" or ord(c) < 32 or ord(c) == 127 for c in name)):
            return
        child = prefix + name
        length = len(child.encode())
        total += length
        if length > 4096 or total > max_bytes:
            raise OverflowError
        if recursive and folder:
            if depth >= 32:
                raise OverflowError
            pending.append((child + "/", depth + 1))
        else:
            rows.append((child, folder))
        if len(rows) == 128:
            flush()

    try:
        while pending:
            prefix, depth = pending.pop()
            path = source.path
            if prefix:
                path = path + ("" if not path or path.endswith("/") else "/") + prefix[:-1]
            source.list_folder(path, append)
            if time.monotonic() - last_update >= 0.25:
                flush()
        if rows:
            flush()
        output.write(struct.pack(">Q", 0))
    except OverflowError:
        # One byte cannot contain a JSON listing. Reserve that length for a traversal limit.
        output.write(struct.pack(">Q", 1))
    output.flush()


def cache_key(source, request):
    """Only an opened file can supply a key. Never include the password or trust-file path."""
    if request[0] in ("jellyfin", "jellyfin+http"):
        tag = source.strong_tag()
        if not tag:
            return bytes(32)
        facts = [source.size, tag]
    elif isinstance(source, Share):
        size, inode, times = source.initial
        if not any(times):
            return bytes(32)
        facts = [size, inode, times]
    elif isinstance(source, Sftp):
        if not source.modified:
            return bytes(32)
        facts = [source.size, source.modified, source.host_identity]
    else:
        source.modified = source.modification_time()
        if not source.modified:
            return bytes(32)
        facts = [source.size, source.modified]
    scheme, host, port, path, account = request[:5]
    fields = [scheme, host.lower(), port, path, account, facts]
    return hashlib.sha256(json.dumps(fields, separators=(",", ":")).encode()).digest()


def serve():
    """Bound memory and accept exactly one validated selection from the parent."""
    if os.name != "nt":
        import resource
        resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
        resource.setrlimit(resource.RLIMIT_AS, (256 << 20, 256 << 20))
    request = json.loads(sys.stdin.buffer.readline(32768))
    if request[-1] not in ("list", "tree", "play", "catalog"):
        raise ValueError
    adapter = {"smb": Share, "smb3": Share, "ftp": Transfer, "ftps": Transfer, "sftp": Sftp,
               "jellyfin": Jellyfin, "jellyfin+http": Jellyfin}[request[0]]
    listing = request[-1] in ("list", "tree")
    if listing:
        limits = request.pop(-2)
    source = adapter(*request)
    try:
        if request[-1] == "catalog":
            source.catalog(json.loads(sys.stdin.buffer.readline(4096)))
            return
        if listing:
            list_entries(source, request[-1] == "tree", limits)
            return
        if not source.size or not 0 < source.size <= 1 << 40:
            raise ValueError
        output = sys.stdout.buffer
        output.write(struct.pack(">Q", source.size))
        output.flush()
        reconnects = 0
        while header := sys.stdin.buffer.read(12):
            offset, count = struct.unpack(">QI", header)
            if count == 0 and offset == 0:
                output.write(cache_key(source, request))
                output.flush()
                continue
            if count == 0 and offset == source.size:
                source.verify_snapshot()
                output.write(b"OK")
                output.flush()
                return
            if not 0 < count <= LIMIT or offset + count > source.size:
                raise ValueError
            try:
                data = source.read(offset, count)
            except ConnectionError:
                # The parent has not received any bytes of this block. Only resume a
                # stamped SMB handle with the same scope, file ID, size and timestamps.
                if not isinstance(source, Share) or reconnects >= 2 or not any(source.initial[2]):
                    raise
                original = source.initial
                source.discard()
                reconnects += 1
                time.sleep(0.1)
                source = Share(*request)
                if source.initial != original:
                    raise OSError
                data = source.read(offset, count)
            if not 0 < len(data) <= count:
                raise OSError
            output.write(struct.pack(">I", len(data)) + data)
            output.flush()
    finally:
        source.close()


if __name__ == "__main__":
    try:
        serve()
    except Exception:
        # Never pass backend exceptions, private paths or server replies to logs.
        sys.exit(1)
