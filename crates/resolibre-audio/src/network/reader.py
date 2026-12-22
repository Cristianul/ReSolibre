"""One private source process per playback or bounded directory request."""

import ctypes as c
import ftplib
import json
import os
import ssl
import struct
import sys

LIMIT = 64 * 1024


class Stat(c.Structure):
    """libsmb2 7.0.0 smb2_stat_64, including its trailing Windows attributes."""

    _fields_ = [("kind", c.c_uint32), ("links", c.c_uint32), ("inode", c.c_uint64),
                ("size", c.c_uint64), ("times", c.c_uint64 * 8),
                ("attributes", c.c_uint32), ("tag", c.c_uint32)]


class Entry(c.Structure):
    """Borrowed smb2dirent. Copy the name before closing the directory."""

    _fields_ = [("name", c.c_char_p), ("info", Stat)]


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
        if lib.smb2_connect_share(ctx, server, share.encode(), login) < 0:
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
        info = Stat()
        if lib.smb2_fstat(ctx, self.handle, c.byref(info)) < 0:
            raise OSError
        if info.kind != 0 or info.attributes & 0x410:
            raise OSError
        self.size = info.size
        self.maximum = lib.smb2_get_max_read_size(ctx)
        if not self.maximum:
            raise OSError

    def list_folder(self, path, visit):
        """Keep traversal on this share, excluding links and special files."""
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
        if not 0 < size <= count:
            raise OSError
        return data.raw[:size]

    def close(self):
        """Release the handle before its owning context on ordinary shutdown."""
        if self.handle:
            self.lib.smb2_close(self.ctx, self.handle)
        self.lib.smb2_destroy_context(self.ctx)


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

    def close(self):
        """Close both sockets without waiting for a remote QUIT acknowledgement."""
        if self.stream:
            self.stream.close()
        self.client.close()


def list_entries(source, recursive):
    """Walk one rooted source with bounded names, depth and retained data."""
    pending = [("", 0)]
    rows = []
    count = total = 0

    def append(name, folder):
        """Validate before issuing any new command, including recursive MLSD."""
        nonlocal count, total
        if name in (".", ".."):
            return
        count += 1
        if count > 16384:
            raise OverflowError
        if (not name or len(name.encode()) > 255 or name.endswith((".", " "))
                or any(c in "/\\:?#*%" or ord(c) < 32 or ord(c) == 127 for c in name)):
            return
        child = prefix + name
        length = len(child.encode())
        total += length
        if length > 4096 or total > 8 * 1024 * 1024:
            raise OverflowError
        if recursive and folder:
            if depth >= 32:
                raise OverflowError
            pending.append((child + "/", depth + 1))
        else:
            rows.append((child, folder))

    while pending:
        prefix, depth = pending.pop()
        path = source.path
        if prefix:
            path = path + ("" if not path or path.endswith("/") else "/") + prefix[:-1]
        source.list_folder(path, append)
    return rows


def serve():
    """Bound memory and accept exactly one validated selection from the parent."""
    if os.name != "nt":
        import resource
        resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
        resource.setrlimit(resource.RLIMIT_AS, (256 << 20, 256 << 20))
    request = json.loads(sys.stdin.buffer.readline(32768))
    if request[-1] not in ("list", "tree", "play"):
        raise ValueError
    adapter = Share if request[0] in ("smb", "smb3") else Transfer
    source = adapter(*request)
    try:
        if request[-1] in ("list", "tree"):
            entries = list_entries(source, request[-1] == "tree")
            payload = json.dumps(entries, ensure_ascii=False).encode()
            sys.stdout.buffer.write(struct.pack(">Q", len(payload)))
            sys.stdout.buffer.write(payload)
            sys.stdout.buffer.flush()
            return
        if not source.size or not 0 < source.size <= 1 << 40:
            raise ValueError
        output = sys.stdout.buffer
        output.write(struct.pack(">Q", source.size))
        output.flush()
        while header := sys.stdin.buffer.read(12):
            offset, count = struct.unpack(">QI", header)
            if not 0 < count <= LIMIT or offset + count > source.size:
                raise ValueError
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
