"""Voice channels.

What works:
* joining / leaving a voice channel and switching it (gateway op 4, Voice State Update);
* your self-mute / self-deafen flags (Discord shows them to everyone);
* a live list of who is in each voice channel with mute / deafen / server-mute /
  streaming / camera flags (READY voice_states + VOICE_STATE_UPDATE);
* audio device discovery for the settings screen (if ``sounddevice`` is installed).

What doesn't (yet): actually sending/receiving audio. Discord voice needs a separate
voice WebSocket, an encrypted UDP RTP stream, the Opus codec and Discord's DAVE
end-to-end encryption (MLS) — XX Kaori does not implement that transport, so it
joins in **monitoring mode**: you're visible in the channel (muted + deafened by
default so nobody expects to hear you), you see who's there, nothing crashes.
"Who is speaking" comes only over the voice connection, so it isn't shown.
"""

from __future__ import annotations

import ctypes.util
import importlib.util
from dataclasses import dataclass, field

from .models import VoiceState

ACTIVATION_MODES = ("voice", "ptt")


@dataclass
class AudioSupport:
    sounddevice: bool
    opus: bool
    input_devices: list[str] = field(default_factory=list)
    output_devices: list[str] = field(default_factory=list)
    error: str = ""

    @property
    def devices_available(self) -> bool:
        return bool(self.input_devices or self.output_devices)

    @property
    def transport(self) -> bool:
        return False  # see module docstring

    def reason(self) -> str:
        if not self.sounddevice:
            return "no audio stack (pip install sounddevice) — monitoring mode"
        if not self.devices_available:
            return "no audio devices on this machine — monitoring mode"
        return "voice audio transport (Opus/UDP + DAVE E2EE) isn't implemented yet — monitoring mode"


def detect_audio() -> AudioSupport:
    """Never raises: on a headless box this just reports what's missing."""
    has_sd = importlib.util.find_spec("sounddevice") is not None
    has_opus = ctypes.util.find_library("opus") is not None
    support = AudioSupport(has_sd, has_opus)
    if has_sd:
        try:
            import sounddevice as sd  # type: ignore[import-not-found]

            for dev in sd.query_devices():
                name = str(dev.get("name", "?"))
                if dev.get("max_input_channels", 0) > 0:
                    support.input_devices.append(name)
                if dev.get("max_output_channels", 0) > 0:
                    support.output_devices.append(name)
        except Exception as exc:  # PortAudio missing, no ALSA, …
            support.error = str(exc)[:120]
    return support


@dataclass
class VoiceSession:
    """Our own voice connection state (what the voice panel shows)."""

    guild_id: str
    channel_id: str
    channel_name: str
    self_mute: bool = True
    self_deaf: bool = True
    activation: str = "voice"
    status: str = "connecting"   # connecting | monitoring | left
    detail: str = ""

    def toggle_mute(self) -> None:
        self.self_mute = not self.self_mute
        if not self.self_mute:
            self.self_deaf = False  # Discord: unmuting also undeafens

    def toggle_deaf(self) -> None:
        self.self_deaf = not self.self_deaf
        if self.self_deaf:
            self.self_mute = True   # Discord: deafening also mutes

    def toggle_activation(self) -> None:
        self.activation = "ptt" if self.activation == "voice" else "voice"


class VoiceRoster:
    """Who is in which voice channel (keyed by user id; a user is in at most one channel)."""

    def __init__(self) -> None:
        self.states: dict[str, VoiceState] = {}

    def update(self, state: VoiceState) -> None:
        if not state.channel_id:
            self.states.pop(state.user_id, None)
        else:
            old = self.states.get(state.user_id)
            if old is not None and not state.name:
                state.name = old.name
            self.states[state.user_id] = state

    def in_channel(self, channel_id: str) -> list[VoiceState]:
        return sorted((s for s in self.states.values() if s.channel_id == channel_id),
                      key=lambda s: (s.name or s.user_id).lower())

    def channel_of(self, user_id: str) -> str | None:
        s = self.states.get(user_id)
        return s.channel_id if s else None

    def clear(self) -> None:
        self.states.clear()


def state_icons(s: VoiceState, ascii_only: bool = False) -> str:
    if ascii_only:
        icons = ("[deaf]" if s.deafened else "") + ("[mute]" if s.muted and not s.deafened else "")
        icons += "[live]" if s.streaming else ""
        icons += "[cam]" if s.video else ""
        return icons
    icons = ("🔇" if s.deafened else "") + ("🎙̸" if s.muted and not s.deafened else "")
    icons += "📺" if s.streaming else ""
    icons += "📷" if s.video else ""
    return icons
