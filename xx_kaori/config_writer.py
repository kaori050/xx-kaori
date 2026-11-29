"""Persist single settings back into config.toml without losing comments.

Line-based on purpose (no extra dependency): finds ``[section]`` and
``key = …`` and rewrites just that line, or inserts it. The result is
re-parsed with tomllib; on any problem the original file is kept.
"""

from __future__ import annotations

import json
import os
import re
import tempfile
import tomllib
from pathlib import Path

from .config import ConfigError

_KEY_RE = re.compile(r"^[A-Za-z0-9_-]+$")


def _toml_value(value: str | int | float | bool) -> str:
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, (int, float)):
        return repr(value)
    return json.dumps(str(value), ensure_ascii=False)  # JSON string == TOML basic string


def set_value(path: Path, section: str, key: str, value: str | int | float | bool) -> None:
    if not _KEY_RE.match(section) or not _KEY_RE.match(key):
        raise ConfigError(f"refusing to write odd key [{section}].{key}")
    text = path.read_text(encoding="utf-8") if path.exists() else ""
    lines = text.splitlines()
    new_line = f"{key} = {_toml_value(value)}"
    header_re = re.compile(rf"^\s*\[\s*{re.escape(section)}\s*\]\s*(#.*)?$")
    any_header_re = re.compile(r"^\s*\[")
    key_re = re.compile(rf"^\s*{re.escape(key)}\s*=")

    start = next((i for i, line in enumerate(lines) if header_re.match(line)), None)
    if start is None:
        if lines and lines[-1].strip():
            lines.append("")
        lines += [f"[{section}]", new_line]
    else:
        end = next((i for i in range(start + 1, len(lines)) if any_header_re.match(lines[i])), len(lines))
        for i in range(start + 1, end):
            if key_re.match(lines[i]):
                comment = ""
                m = re.search(r"\s+#.*$", lines[i])
                if m and not lines[i].rstrip().endswith('"'):
                    comment = m.group(0)
                lines[i] = new_line + comment
                break
        else:
            insert_at = end
            while insert_at > start + 1 and not lines[insert_at - 1].strip():
                insert_at -= 1
            lines.insert(insert_at, new_line)

    new_text = "\n".join(lines) + "\n"
    try:
        parsed = tomllib.loads(new_text)
    except tomllib.TOMLDecodeError as exc:
        raise ConfigError(f"could not update {path}: {exc}") from exc
    if parsed.get(section, {}).get(key) != value:
        raise ConfigError(f"could not update {path}: value did not round-trip")

    path.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp = tempfile.mkstemp(dir=path.parent, prefix=".config-", suffix=".toml")
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as fh:
            fh.write(new_text)
        os.chmod(tmp, 0o600)
        os.replace(tmp, path)
    except BaseException:
        try:
            os.unlink(tmp)
        except OSError:
            pass
        raise
