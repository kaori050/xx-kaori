"""Where account tokens live.

* ``KeyringVault`` — the OS secret store via ``keyring`` (macOS Keychain, Windows
  Credential Manager, Secret Service/KWallet on Linux desktops). session.json then
  keeps only names/ids, never the token.
* ``FileVault``    — the token stays in session.json (dir 0700, file 0600). Used on
  headless boxes where no secret service exists, or when you choose it.

``make_vault("auto")`` picks the keyring when a real (non-file, non-null) backend is
available, else the file. Encrypting the token with a key stored next to it would
add no real protection, so XX Kaori doesn't pretend to.
"""

from __future__ import annotations

from typing import Protocol

SERVICE = "xx-kaori"
VAULT_MODES = ("auto", "keyring", "file")


class TokenVault(Protocol):
    name: str
    inline: bool  # True: token is stored inside session.json

    def get(self, user_id: str) -> str | None: ...
    def set(self, user_id: str, token: str) -> None: ...
    def delete(self, user_id: str) -> None: ...


class FileVault:
    name = "file (0600)"
    inline = True

    def get(self, user_id: str) -> str | None:  # tokens are read from session.json itself
        return None

    def set(self, user_id: str, token: str) -> None:
        return None

    def delete(self, user_id: str) -> None:
        return None


class KeyringVault:
    inline = False

    def __init__(self, backend=None) -> None:
        import keyring  # noqa: F401  (import error -> caller falls back)

        self._kr = backend or keyring.get_keyring()
        self.name = f"keyring ({type(self._kr).__name__})"

    def get(self, user_id: str) -> str | None:
        return self._kr.get_password(SERVICE, user_id)

    def set(self, user_id: str, token: str) -> None:
        self._kr.set_password(SERVICE, user_id, token)

    def delete(self, user_id: str) -> None:
        try:
            self._kr.delete_password(SERVICE, user_id)
        except Exception:
            pass


def keyring_usable() -> bool:
    try:
        import keyring
        from keyring.backends import fail, null
    except Exception:
        return False
    kr = keyring.get_keyring()
    bad = (fail.Keyring, null.Keyring)
    chained = getattr(kr, "backends", None)
    if chained is not None:
        return any(not isinstance(b, bad) for b in chained)
    return not isinstance(kr, bad) and "plaintext" not in type(kr).__name__.lower()


def make_vault(mode: str = "auto") -> TokenVault:
    if mode not in VAULT_MODES:
        raise ValueError(f"token storage {mode!r}; expected one of {VAULT_MODES}")
    if mode == "file":
        return FileVault()
    if mode == "keyring" or keyring_usable():
        try:
            return KeyringVault()
        except Exception:
            if mode == "keyring":
                raise
    return FileVault()
