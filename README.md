# XX Kaori

Терминальный клиент Discord (TUI) на Python + [Textual](https://textual.textualize.io/).

- без телеметрии;
- настраиваемый `API_BASE_URL`;
- темы `black`, `blue`, `green`;
- переключаемые стили шрифтов;
- шуточное шифрование;
- локальные «Nitro-плюшки».

![XX Kaori](docs/features.svg)

| black | blue | green |
|---|---|---|
| ![](docs/theme-black.svg) | ![](docs/theme-blue.svg) | ![](docs/theme-green.svg) |

---

## 1. Установка и запуск

Нужен Python 3.11+.

```bash
git clone https://github.com/kaori050/xx-kaori.git
cd xx-kaori
python3 -m venv .venv
.venv/bin/pip install -e '.[dev]'
```

Офлайн-демо: фейковые серверы, сеть заблокирована полностью.

```bash
.venv/bin/xx-kaori --demo
```

Подключение к Discord (или к совместимому серверу):

```bash
cp .env.example .env          # впишите DISCORD_TOKEN=<токен бота>
.venv/bin/xx-kaori
```

| Флаг | Назначение |
|---|---|
| `--demo` | офлайн-демо |
| `--check` | показать итоговую конфигурацию (токен скрыт) и выйти |
| `--theme black\|blue\|green` | стартовая тема |
| `--font default\|mono-bold\|nerd-glyphs\|retro-ascii` | стартовый стиль шрифта |
| `--font-snippet [terminal]` | вывести фрагмент конфига шрифта для эмулятора терминала |
| `--api-url URL`, `--gateway-url URL` | переопределить адреса на этот запуск |
| `--config FILE`, `--env-file FILE` | другие файлы конфигурации |

Тесты:

```bash
.venv/bin/python -m pytest -q
```

> Используйте **токен бота** (`auth_scheme = "Bot"`). Автоматизация обычного пользовательского
> аккаунта через API («self-bot») нарушает правила Discord. Режим `raw` предназначен для
> self-hosted серверов с совместимым API (например, Spacebar).

## 2. Конфигурация и `API_BASE_URL`

Порядок приоритета: **значения по умолчанию < `config.toml` < `.env` < переменные окружения < флаги CLI**.

Где ищется `config.toml`:
1. `--config` или `XX_KAORI_CONFIG`;
2. `./config.toml`;
3. `~/.config/xx-kaori/config.toml` (`$XDG_CONFIG_HOME`).

Команды `/theme`, `/font` и `/termfont` записывают изменения обратно в этот файл, сохраняя комментарии.

```toml
[api]
base_url    = "https://discord.com/api/v10"                   # env: DISCORD_API_URL / API_BASE_URL
gateway_url = "wss://gateway.discord.gg/?v=10&encoding=json"  # env: DISCORD_GATEWAY_URL
```

```bash
DISCORD_API_URL=https://chat.example.org/api/v9 \
DISCORD_GATEWAY_URL=wss://gateway.chat.example.org \
.venv/bin/xx-kaori --check
```

Все запросы строятся только от этих двух адресов. Полный пример — [`config.example.toml`](config.example.toml).

## 3. Темы

| Как | Действие |
|---|---|
| `F2` / `Ctrl+T` | следующая тема |
| `F5` / `F6` / `F7` | `black` / `blue` / `green` |
| `/theme green`, `/themes` | по имени / список (сохраняется в конфиг) |

Цвета переопределяются в `[themes.<name>]`, новая тема задаётся через `base = "black"`.
Символы — в `[symbols]`, тип рамки — в `[ui].border`.

## 4. Шрифты

Терминальное приложение не может само поменять шрифт эмулятора терминала, поэтому шрифты работают на двух уровнях.

**1) Стили шрифта внутри приложения.** Переключаются мгновенно и сохраняются в `[fonts].style`.

| Стиль | Что меняет |
|---|---|
| `default` | обычный текст, символы из вашего `[symbols]`, баннер в рамке |
| `mono-bold` | ЗАГЛАВНЫЕ жирные заголовки, жирные метки времени, разделители `━`, баннеры крупными буквами `█` |
| `nerd-glyphs` | иконки Nerd Font для серверов, каналов, статуса, замка и закладок (нужен Nerd Font в терминале) |
| `retro-ascii` | только ASCII, з а г о л о в к и в р а з р я д к у, `[БЕЙДЖИ]`, баннеры пиксельным шрифтом `#`; работает в любом терминале |

Переключение: `F10` / `Ctrl+O` (по кругу), `/font retro-ascii`, `/fonts` (превью), `XX_KAORI_FONT`, `--font`.

![retro-ascii](docs/font-retro-ascii.svg)

**2) Шрифт эмулятора терминала.** Семейство и размер хранятся в `[fonts].family` / `[fonts].size`. XX Kaori генерирует готовые фрагменты конфига для `kitty`, `alacritty`, `foot`, `wezterm`, `ghostty`, `iterm2` и `windows-terminal`. Терминал определяется автоматически, либо его можно задать через `[fonts].terminal`.

| Команда | Что делает |
|---|---|
| `/termfont` | фрагмент для текущего терминала |
| `/termfont alacritty` | фрагмент для указанного терминала |
| `/termfont family Iosevka Term` | задать семейство (сохраняется в конфиг) |
| `/termfont size 14` | задать размер (сохраняется в конфиг) |
| `/termfont export [terminal]` | записать файл в `~/.config/xx-kaori/terminal-fonts/` и подсказать строку `include` |
| `/termfont apply` | сразу поменять размер (только kitty, нужен `allow_remote_control`) |
| `xx-kaori --font-snippet kitty` | то же самое из командной строки |

## 5. Проверка, что телеметрия отключена

В клиенте нет кода аналитики, метрик или crash-репортов. При запуске `xx_kaori/privacy.py` дополнительно:
- принудительно выставляет `TELEMETRY_ENABLED=false`, `DO_NOT_TRACK=1` и другие opt-out-переменные;
- перехватывает `socket.getaddrinfo` и `socket.connect`: соединения возможны только с хостами из `API_BASE_URL` и `DISCORD_GATEWAY_URL`;
- HTTP-клиент игнорирует прокси из окружения, не следует редиректам и проверяет хост каждого запроса;
- адрес `resume_gateway_url`, присланный сервером, игнорируется;
- в `--demo` не разрешён ни один хост.

```bash
TELEMETRY_ENABLED=true .venv/bin/xx-kaori --check     # отказ запуска, код выхода 2
```

```bash
.venv/bin/xx-kaori --check | grep -iE "telemetry|allowed"
```

```bash
grep -rnE "^\s*(import|from)\s+(sentry_sdk|mixpanel|analytics|segment|posthog|amplitude|datadog|bugsnag|rollbar)" xx_kaori/   # пусто
```

```bash
.venv/bin/python -m pytest -q tests/test_integration.py   # мок-сервер Discord на 127.0.0.1 + блокировка чужих хостов
```

```bash
lsof -nP -iTCP -a -p "$(pgrep -f xx_kaori | head -1)"     # живые соединения: только ваши хосты
```

В самом клиенте `/privacy` показывает флаг телеметрии, состояние сетевого guard, разрешённые хосты и число заблокированных попыток.

## 6. «Терминальный Nitro» (локально)

Всё это видно только в вашем окне. Клиент не обращается к биллингу и ничего не открывает на сервере.

| Фича | Как |
|---|---|
| Бейджи со стилями `static` / `blink` / `rainbow` / `pulse` | `[perks].badges`, `/badge add VIP blink`, `/badge del`, `/badge clear`, `F8` — анимация |
| Кастомный статус | `/status :coffee: пишу код` |
| Цвета ников: `#hex`, `rainbow`, `gradient:#a:#b` | `[perks.nick_colours]` |
| Префиксы, разделители дат, баннер канала | `[perks]`, `/banner TEXT` |
| Длинные сообщения | больше 2000 символов уходят несколькими частями (`split_long`) |
| Шорткоды `:skull:` `:fire:` `:cat:` `:shrug:`… | разворачиваются при отправке, `/emotes` |
| ASCII-стикеры | `/sticker cat`, `F4` |

## 7. Удобства

| Фича | Как |
|---|---|
| Поиск | `Ctrl+F` / `/find слово from:alice in:general is:saved` |
| Переход к каналу | `Ctrl+P`, `/go name`, `/find #name` |
| Действия с сообщением | `Ctrl+K`: закладка, локальная реакция, цитата, копирование |
| Закладки | `/save [n] [заметка]`, `Ctrl+B`, `/unsave` |
| Макросы | `/m gm`, `F3`, `/macro add <имя> <текст>` (`{me} {channel} {guild} {time} {date} {extra}`) |
| Упоминания | звонок `\x07` и подсветка `(!)`; `F9` или `/bell off`, `/notify all\|mentions\|off`, `/watch слово` |
| История ввода | `↑` / `↓` в поле сообщения |
| Узкий терминал | колонки серверов и каналов скрываются автоматически |
| Шифрование для приколов (не защита!) | `/s rot13 текст`, `>>xor:pw текст`, `/enc b64 3`, `/key pw` |
| Справка | `F1` / `/help` |

Закладки, реакции, макросы и настройки звонка хранятся в `~/.local/share/xx-kaori/state.json`
(права `600`). Другое место задаётся через `[storage].path` или `XX_KAORI_DATA`; `none` — хранить только в памяти.

## 8. Горячие клавиши

| Клавиша | Действие |
|---|---|
| `F1` | помощь |
| `F2` / `Ctrl+T`, `F5` `F6` `F7` | тема |
| `F10` / `Ctrl+O` | стиль шрифта |
| `F3` / `F4` | макросы / стикеры |
| `F8` / `F9` | анимация бейджей / звонок |
| `Ctrl+K` / `Ctrl+F` / `Ctrl+P` / `Ctrl+B` | действия с сообщением / поиск / переход к каналу / закладки |
| `Ctrl+G` / `Ctrl+L` / `Ctrl+E` | фокус: серверы / каналы / поле ввода |
| `Esc` | закрыть диалог |
| `Ctrl+Q` | выход |

## 9. Структура

```
xx_kaori/
├── __main__.py       CLI: opt-out → конфиг → проверка → сетевой guard → UI
├── config.py         config.toml + .env + ENV, API_BASE_URL, путь XDG
├── config_writer.py  запись настроек обратно в config.toml (с сохранением комментариев)
├── privacy.py        TELEMETRY_ENABLED=false + allowlist сокетов
├── themes.py         black / blue / green
├── fonts.py          стили шрифта + фрагменты для эмуляторов терминала
├── funcrypt.py       шуточное шифрование
├── perks.py          «Terminal Nitro»
├── emotes.py         шорткоды, стикеры
├── store.py          локальные закладки / реакции / макросы
├── search.py         /find
├── notify.py         звонок и подсветка
├── models.py         модели данных
├── net/              rest.py, gateway.py, backend.py (Discord + демо)
└── ui/               app.py, render.py, widgets.py, screens.py, app.tcss
tests/                юнит-тесты, UI-тесты (Textual Pilot), интеграция с мок-сервером Discord
```
