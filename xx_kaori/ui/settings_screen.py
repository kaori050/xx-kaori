"""Settings: tabs + radio buttons / switches. Every change applies immediately and is
saved to config.toml (comments are kept). ←/→ switch tabs · Tab/↑/↓ move · Enter/Space choose."""

from __future__ import annotations

from typing import Any

from rich.text import Text
from textual import on
from textual.app import ComposeResult
from textual.binding import Binding
from textual.containers import Horizontal, VerticalScroll
from textual.screen import Screen
from textual.widgets import Button, Input, RadioButton, RadioSet, Static, Switch, TabbedContent, TabPane

# setting -> list of (label, value)
CHOICES: dict[str, list[tuple[str, Any]]] = {
    "theme": [("Black", "black"), ("Blue", "blue"), ("Green", "green")],
    "font": [("Default", "default"), ("Bold Headers", "bold-headers"), ("Nerd Icons", "nerd-icons"),
             ("Retro ASCII", "retro-ascii")],
    "density": [("Normal", "normal"), ("Compact", "compact")],
    "images": [("Auto (colour previews)", "auto"), ("ASCII", "ascii"), ("Hide", "hide")],
    "default_encryption": [("Off", "off"), ("ROT13", "rot13"), ("XOR (needs key)", "xor"), ("Base64", "base64")],
    "notify_level": [("All messages", "all"), ("Mentions & DMs", "mentions"), ("Off", "off")],
    "voice_activation": [("Voice activity", "voice"), ("Push-to-talk", "ptt")],
    "voice_volume": [("25%", 25), ("50%", 50), ("75%", 75), ("100%", 100), ("150%", 150), ("200%", 200)],
}
SWITCHES = {
    "gif_autoplay": "Play GIFs automatically in the viewer",
    "bell": "Terminal bell on mentions",
    "flash": "Highlight channels + pop-up on mentions",
    "load_media": "Load images from Discord's media CDN (cdn.discordapp.com, *.discordapp.net)",
    "auto_open_captcha_browser": "Open CAPTCHA pages in a browser automatically",
    "strict_api_only": "Strict API only (block every other host)",
}


class SettingsScreen(Screen[None]):
    BINDINGS = [Binding("escape", "app.pop_screen", "Close")]

    def __init__(self, values: dict[str, Any], devices: tuple[list[str], list[str]], audio_note: str) -> None:
        super().__init__()
        self.values = values
        self.inputs, self.outputs = devices
        self.audio_note = audio_note
        self._ids: dict[str, tuple[str, Any]] = {}

    # ------------------------------------------------------------- builders
    def _radio(self, setting: str, choices: list[tuple[str, Any]] | None = None) -> RadioSet:
        buttons = []
        for i, (label, value) in enumerate(choices or CHOICES[setting]):
            bid = f"opt-{setting}-{i}"
            self._ids[bid] = (setting, value)
            buttons.append(RadioButton(label, value=self.values.get(setting) == value, id=bid))
        return RadioSet(*buttons, id=f"set-{setting}")

    def _switch(self, setting: str) -> Horizontal:
        return Horizontal(Switch(bool(self.values.get(setting)), id=f"sw-{setting}"),
                          Static(SWITCHES[setting], classes="switch-label"), classes="switch-row")

    @staticmethod
    def _h(text: str) -> Static:
        return Static(Text(text, style="bold"), classes="set-h")

    def compose(self) -> ComposeResult:
        yield Static(Text("Settings — changes apply immediately and are saved  ·  Esc closes", style="bold"),
                     id="settings-title")
        with TabbedContent(id="settings-tabs"):
            with TabPane("Appearance", id="tab-look"):
                with VerticalScroll():
                    yield self._h("Theme")
                    yield self._radio("theme")
                    yield self._h("Font style")
                    yield self._radio("font")
                    yield self._h("Message density")
                    yield self._radio("density")
            with TabPane("Chat & media", id="tab-chat"):
                with VerticalScroll():
                    yield self._h("Images in chat")
                    yield self._radio("images")
                    yield self._switch("gif_autoplay")
                    yield self._switch("load_media")
                    yield self._h("Encrypt my messages by default (fun, not security)")
                    yield self._radio("default_encryption")
                    yield Horizontal(Input(self.values.get("default_xor_key", ""), placeholder="XOR key",
                                           password=True, id="xor-key"),
                                     Button("Save key", id="save-xor"), classes="switch-row")
                    yield self._h("Notifications")
                    yield self._switch("bell")
                    yield self._switch("flash")
                    yield self._radio("notify_level")
            with TabPane("Voice & audio", id="tab-voice"):
                with VerticalScroll():
                    yield Static(Text(self.audio_note, style="italic"), classes="set-note")
                    yield self._h("Microphone")
                    yield self._radio("voice_input", [(d, d) for d in ["default", *self.inputs]])
                    yield self._h("Output")
                    yield self._radio("voice_output", [(d, d) for d in ["default", *self.outputs]])
                    yield self._h("Volume")
                    yield self._radio("voice_volume")
                    yield self._h("Activation")
                    yield self._radio("voice_activation")
            with TabPane("Network & privacy", id="tab-net"):
                with VerticalScroll():
                    yield self._h("API_BASE_URL (used from the next connection)")
                    yield Horizontal(Input(self.values.get("api_base_url", ""), id="api-url"),
                                     Button("Save", id="save-api"), Button("Save & reconnect", id="save-api-now"),
                                     classes="switch-row")
                    yield Static(Text("Your saved login token is sent to this address — only use servers you trust.",
                                      style="italic"), classes="set-note")
                    yield self._switch("auto_open_captcha_browser")
                    yield self._switch("strict_api_only")
                    yield self._h("Telemetry")
                    yield Static(Text("Disabled permanently — XX Kaori has no analytics, metrics or crash reports.",
                                      style="bold"), classes="set-note")
                    yield Static("", id="net-status", classes="set-note")

    # ------------------------------------------------------------- events
    def _apply(self, setting: str, value: Any) -> bool:
        apply = getattr(self.app, "apply_setting", None)
        if apply is None:
            return False
        error = apply(setting, value)
        if error:
            self.notify(error, severity="error")
            return False
        self.values[setting] = value
        return True

    def _revert_radio(self, setting: str) -> None:
        """Put the radio back on the value that is actually in effect."""
        current = self.values.get(setting)
        for bid, (s, v) in self._ids.items():
            if s == setting and v == current:
                self.query_one(f"#{bid}", RadioButton).value = True

    @on(RadioSet.Changed)
    def _radio_changed(self, event: RadioSet.Changed) -> None:
        bid = event.pressed.id or ""
        if bid in self._ids:
            setting, value = self._ids[bid]
            if self.values.get(setting) != value and not self._apply(setting, value):
                self.call_after_refresh(self._revert_radio, setting)

    @on(Switch.Changed)
    def _switch_changed(self, event: Switch.Changed) -> None:
        setting = (event.switch.id or "").removeprefix("sw-")
        if setting in SWITCHES and bool(self.values.get(setting)) != event.value:
            if not self._apply(setting, event.value):
                event.switch.value = bool(self.values.get(setting))

    @on(Button.Pressed, "#save-xor")
    def _save_xor(self) -> None:
        self._apply("default_xor_key", self.query_one("#xor-key", Input).value.strip())

    @on(Input.Submitted, "#xor-key")
    def _xor_enter(self, event: Input.Submitted) -> None:
        event.stop()
        self._save_xor()

    @on(Input.Submitted, "#api-url")
    @on(Button.Pressed, "#save-api")
    @on(Button.Pressed, "#save-api-now")
    def _save_api(self, event: Button.Pressed | Input.Submitted) -> None:
        if isinstance(event, Input.Submitted):
            event.stop()
        value = self.query_one("#api-url", Input).value.strip().rstrip("/")
        self._apply("api_base_url", value)
        button_id = getattr(getattr(event, "button", None), "id", None)
        if button_id == "save-api-now" and self.values.get("api_base_url") == value:
            reconnect = getattr(self.app, "reconnect_soon", None)
            if reconnect:
                reconnect()
        self.query_one("#net-status", Static).update(Text(f"API_BASE_URL = {self.values.get('api_base_url')}"))
