"""Telemetry kill-switch and outbound network allowlist.

XX Kaori contains no analytics, metrics, crash reporting or tracking code.
This module additionally enforces, at runtime, that the process can only
open network connections to the hosts named in API_BASE_URL and
DISCORD_GATEWAY_URL:

1. Opt-out env vars are set for any library that honours them.
2. ``socket.getaddrinfo`` refuses to resolve any non-allowlisted hostname
   (and records which IPs the allowed hosts resolve to).
3. ``socket.socket.connect`` / ``connect_ex`` refuse any INET/INET6
   destination whose IP was not produced by resolving an allowed host.
4. The HTTP client checks every request URL (see net/rest.py) and ignores
   proxy env vars, so traffic cannot be silently redirected.
"""

from __future__ import annotations

import ipaddress
import os
import socket
import threading
from typing import Iterable

OPT_OUT_ENV = {
    "TELEMETRY_ENABLED": "false",
    "DO_NOT_TRACK": "1",
    "TEXTUAL_TELEMETRY": "0",
    "DISABLE_TELEMETRY": "1",
    "SENTRY_DSN": "",
    "HF_HUB_DISABLE_TELEMETRY": "1",
}


class BlockedConnectionError(ConnectionRefusedError):
    """A connection to a non-allowlisted destination was attempted."""


class NetworkGuard:
    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._allowed_hosts: set[str] = set()
        self._allowed_suffixes: set[str] = set()
        self._allowed_ips: set[str] = set()
        self._installed = False
        self._orig_getaddrinfo = socket.getaddrinfo
        self._orig_connect = socket.socket.connect
        self._orig_connect_ex = socket.socket.connect_ex
        self.blocked: list[str] = []  # in-memory audit trail, never sent anywhere

    # ----------------------------------------------------------------- policy
    def allow(self, hosts: Iterable[str]) -> None:
        """Hosts or ``*.suffix`` patterns (e.g. ``*.discordapp.net``)."""
        with self._lock:
            for host in hosts:
                host = host.lower().strip("[]")
                if not host:
                    continue
                if host.startswith("*."):
                    self._allowed_suffixes.add(host[1:])  # ".discordapp.net"
                    continue
                self._allowed_hosts.add(host)
                if _is_ip(host):
                    self._allowed_ips.add(_normalise_ip(host))

    def reset(self) -> None:
        with self._lock:
            self._allowed_hosts.clear()
            self._allowed_suffixes.clear()
            self._allowed_ips.clear()
            self.blocked.clear()

    @property
    def installed(self) -> bool:
        return self._installed

    def is_host_allowed(self, host: str | None) -> bool:
        if not host:
            return False
        host = host.lower().strip("[]")
        return host in self._allowed_hosts or any(host.endswith(s) for s in self._allowed_suffixes)

    def _block(self, what: str) -> BlockedConnectionError:
        self.blocked.append(what)
        return BlockedConnectionError(
            f"XX Kaori network guard: outbound connection to {what!r} blocked "
            f"(allowed: {sorted(self._allowed_hosts)})"
        )

    # ---------------------------------------------------------------- patches
    def _guarded_getaddrinfo(self, host, port, *args, **kwargs):
        if host is None:
            return self._orig_getaddrinfo(host, port, *args, **kwargs)
        name = host.decode() if isinstance(host, bytes) else str(host)
        if not self.is_host_allowed(name):
            raise self._block(name)
        infos = self._orig_getaddrinfo(host, port, *args, **kwargs)
        with self._lock:
            for info in infos:
                sockaddr = info[4]
                if sockaddr and isinstance(sockaddr[0], str):
                    self._allowed_ips.add(_normalise_ip(sockaddr[0]))
        return infos

    def _check_address(self, sock: socket.socket, address) -> None:
        if sock.family not in (socket.AF_INET, socket.AF_INET6):
            return  # AF_UNIX etc. are local-only
        ip = address[0] if isinstance(address, tuple) else str(address)
        if _normalise_ip(ip) not in self._allowed_ips:
            raise self._block(ip)

    def install(self) -> None:
        if self._installed:
            return
        guard = self

        def connect(sock, address):
            guard._check_address(sock, address)
            return guard._orig_connect(sock, address)

        def connect_ex(sock, address):
            guard._check_address(sock, address)
            return guard._orig_connect_ex(sock, address)

        socket.getaddrinfo = self._guarded_getaddrinfo
        socket.socket.connect = connect
        socket.socket.connect_ex = connect_ex
        self._installed = True

    def uninstall(self) -> None:
        if not self._installed:
            return
        socket.getaddrinfo = self._orig_getaddrinfo
        socket.socket.connect = self._orig_connect
        socket.socket.connect_ex = self._orig_connect_ex
        self._installed = False


def _is_ip(value: str) -> bool:
    try:
        ipaddress.ip_address(value.split("%", 1)[0])
        return True
    except ValueError:
        return False


def _normalise_ip(value: str) -> str:
    try:
        ip = ipaddress.ip_address(value.split("%", 1)[0])
    except ValueError:
        return value
    if isinstance(ip, ipaddress.IPv6Address) and ip.ipv4_mapped:
        ip = ip.ipv4_mapped
    return str(ip)


GUARD = NetworkGuard()


ORIGINAL_ENV: dict[str, str] = {}


def disable_telemetry() -> None:
    """Force-set opt-out variables (overriding anything inherited).

    A snapshot of the user's environment is kept in ``ORIGINAL_ENV`` so the
    config loader can still see (and reject) e.g. ``TELEMETRY_ENABLED=true``.
    """
    if not ORIGINAL_ENV:
        ORIGINAL_ENV.update(os.environ)
    for key, value in OPT_OUT_ENV.items():
        os.environ[key] = value


def lock_down(allowed_hosts: Iterable[str]) -> NetworkGuard:
    """Disable telemetry and restrict all outbound traffic to ``allowed_hosts``."""
    disable_telemetry()
    GUARD.reset()
    GUARD.allow(allowed_hosts)
    GUARD.install()
    return GUARD
