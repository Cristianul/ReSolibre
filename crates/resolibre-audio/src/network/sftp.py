"""Read-only SFTP inside the disposable reader, using libssh2's blocking API."""

import ctypes as c
import os
import socket
import stat
import sys


class Attributes(c.Structure):
    """LIBSSH2_SFTP_ATTRIBUTES uses native unsigned long even on Win64."""

    _fields_ = [("flags", c.c_ulong), ("size", c.c_uint64), ("uid", c.c_ulong),
                ("gid", c.c_ulong), ("mode", c.c_ulong), ("atime", c.c_ulong),
                ("mtime", c.c_ulong)]


def ssh_api():
    """Load only the system ABI or the dedicated Windows runtime beside Python."""
    windows = os.name == "nt"
    path = os.path.join(os.path.dirname(sys.executable), "libssh2.dll") if windows else "libssh2.so.1"
    lib = c.CDLL(path)
    ptr, text, num, size = c.c_void_p, c.c_char_p, c.c_int, c.c_size_t
    signatures = {
        "init": (num, num),
        "session_init_ex": (ptr, ptr, ptr, ptr, ptr),
        "session_set_timeout": (None, ptr, c.c_long),
        "session_handshake": (num, ptr, size if windows else num),
        "session_hostkey": (ptr, ptr, ptr, ptr),
        "knownhost_init": (ptr, ptr),
        "knownhost_readline": (num, ptr, text, size, num),
        "knownhost_check": (num, ptr, text, ptr, size, num, ptr),
        "knownhost_free": (None, ptr),
        "userauth_password_ex": (num, ptr, text, c.c_uint, text, c.c_uint, ptr),
        "sftp_init": (ptr, ptr),
        "sftp_open_ex": (ptr, ptr, text, c.c_uint, c.c_ulong, c.c_long, num),
        "sftp_readdir_ex": (num, ptr, ptr, size, ptr, size, ptr),
        "sftp_stat_ex": (num, ptr, text, c.c_uint, num, ptr),
        "sftp_fstat_ex": (num, ptr, ptr, num),
        "sftp_seek64": (None, ptr, c.c_uint64),
        "sftp_read": (c.c_ssize_t, ptr, ptr, size),
        "sftp_close_handle": (num, ptr),
        "sftp_shutdown": (num, ptr),
        "session_free": (num, ptr),
        "exit": (None,),
    }
    for name, (result, *args) in signatures.items():
        function = getattr(lib, "libssh2_" + name)
        function.restype, function.argtypes = result, args
        setattr(lib, name, function)
    return lib


class Sftp:
    """One server, one verified host key and at most one open handle per process."""

    def __init__(self, scheme, host, port, path, user, password, known_hosts, mode):
        """Check the exact SSH endpoint before sending any account data."""
        lib = self.lib = ssh_api()
        if lib.init(0):
            raise OSError
        session = self.session = lib.session_init_ex(None, None, None, None)
        if not session:
            raise OSError
        lib.session_set_timeout(session, 5000)
        self.socket = socket.create_connection((host, port), timeout=5)
        self.socket.setblocking(True)
        if lib.session_handshake(session, self.socket.fileno()):
            raise OSError
        endpoint = host if port == 22 else f"[{host}]:{port}"
        self.verify_host(known_hosts, endpoint.lower().encode())
        login, secret = user.encode(), password.encode()
        if lib.userauth_password_ex(session, login, len(login), secret, len(secret), None):
            raise PermissionError
        self.sftp = lib.sftp_init(session)
        if not self.sftp:
            raise OSError
        self.path = "/" + path
        self.handle = None
        self.offset = 0
        if mode == "play":
            self.handle = self.open_handle(self.path, False)
            self.size, self.modified = self.facts()

    def verify_host(self, path, endpoint):
        """Accept only an existing OpenSSH match. Never enroll, prompt or fall back to another port."""
        lib = self.lib
        length, kind = c.c_size_t(), c.c_int()
        key = lib.session_hostkey(self.session, c.byref(length), c.byref(kind))
        if not key or kind.value not in (1, 3, 4, 5, 6):
            raise PermissionError
        # Plain endpoint, raw key. libssh2's known-host key enum also includes RSA1.
        flags = 1 | (1 << 16) | ((kind.value + 1) << 18)
        hosts = lib.knownhost_init(self.session)
        if not hosts:
            raise OSError
        try:
            with open(path, "rb") as source:
                data = source.read(4 * 1024 * 1024 + 1)
            if len(data) > 4 * 1024 * 1024:
                raise ValueError
            for line in data.splitlines():
                line = line.strip()
                if not line or line.startswith(b"#"):
                    continue
                # Unsupported policy markers must not silently bypass a revocation.
                if line.startswith(b"@revoked") or len(line) > 16384 or b"\0" in line:
                    raise PermissionError
                if not line.startswith(b"@") and lib.knownhost_readline(hosts, line, len(line), 1):
                    raise ValueError
            if lib.knownhost_check(hosts, endpoint, key, length.value, flags, None) != 0:
                raise PermissionError
            self.host_identity = hashlib.sha256(c.string_at(key, length.value)).hexdigest()
        finally:
            lib.knownhost_free(hosts)

    def open_handle(self, path, folder):
        """Reject symbolic links and special files before opening a read-only handle."""
        name, info = path.encode(), Attributes()
        if self.lib.sftp_stat_ex(self.sftp, name, len(name), 1, c.byref(info)):
            raise OSError
        expected = stat.S_ISDIR if folder else stat.S_ISREG
        if not info.flags & 4 or not expected(info.mode):
            raise ValueError
        handle = self.lib.sftp_open_ex(self.sftp, name, len(name), 0 if folder else 1, 0, int(folder))
        if not handle:
            raise OSError
        return handle

    def list_folder(self, path, visit):
        """Consume entries incrementally, distinguishing a failed read from end of directory."""
        handle = self.open_handle(path, True)
        name = c.create_string_buffer(4096)
        try:
            while True:
                info = Attributes()
                count = self.lib.sftp_readdir_ex(handle, name, len(name), None, 0, c.byref(info))
                if not count:
                    return
                if count < 0 or count >= len(name) or not info.flags & 4:
                    raise OSError
                if stat.S_ISDIR(info.mode) or stat.S_ISREG(info.mode):
                    visit(name.raw[:count].decode(), stat.S_ISDIR(info.mode))
        finally:
            self.lib.sftp_close_handle(handle)

    def facts(self):
        """Require a regular file with known length and modification time."""
        info = Attributes()
        if self.lib.sftp_fstat_ex(self.handle, c.byref(info), 0):
            raise OSError
        if info.flags & 13 != 13 or not stat.S_ISREG(info.mode):
            raise ValueError
        return info.size, info.mtime

    def read(self, offset, count):
        """Seek only on discontinuities so sequential reads retain libssh2's read-ahead."""
        if offset != self.offset:
            self.lib.sftp_seek64(self.handle, offset)
        data = c.create_string_buffer(count)
        size = self.lib.sftp_read(self.handle, data, count)
        if size <= 0 or size > count:
            raise OSError
        self.offset = offset + size
        return data.raw[:size]

    def verify_snapshot(self):
        """Reject observable changes during the full analysis download."""
        if self.facts() != (self.size, self.modified):
            raise OSError

    def close(self):
        """Release handles in ownership order. Parent timeouts also cover teardown."""
        if self.handle:
            self.lib.sftp_close_handle(self.handle)
        self.lib.sftp_shutdown(self.sftp)
        self.lib.session_free(self.session)
        self.socket.close()
        self.lib.exit()
