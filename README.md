<p align="center">
  <a href="https://github.com/Luneterm/luneterm/releases/latest">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/images/luneterm-dark.svg">
      <img alt="Luneterm: a glass terminal for Windows, macOS and Linux, in native Rust" src="docs/images/luneterm-light.svg" width="560">
    </picture>
  </a>
</p>

<p align="center">
  <a href="#-whats-in-it"><b>What's in it</b></a> ·
  <a href="#-install"><b>Install</b></a> ·
  <a href="#-control-it-from-a-script"><b>Scripting</b></a> ·
  <a href="#-build-it"><b>Build it</b></a> ·
  <a href="#-crates"><b>Crates</b></a> ·
  <a href="#-developing"><b>Developing</b></a>
</p>

<p align="center">
  <img alt="Rust" src="https://img.shields.io/badge/100%25-Rust-f0743e?style=flat-square&logo=rust&logoColor=white">
  <img alt="Edition 2024" src="https://img.shields.io/badge/edition-2024-7c9cff?style=flat-square">
  <a href="https://github.com/Luneterm/luneterm/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/Luneterm/luneterm?style=flat-square&label=release&color=9b7bff"></a>
  <a href="https://github.com/Luneterm/luneterm/releases/latest"><img alt="Release date" src="https://img.shields.io/github/release-date/Luneterm/luneterm?style=flat-square&label=released&color=3c4255"></a>
  <a href="LICENSE-APACHE"><img alt="License" src="https://img.shields.io/badge/license-Apache--2.0-3c4255?style=flat-square"></a>
</p>

**Luneterm** is a small terminal with a glass look, written in Rust. Its VT engine is a test-first port
of xterm.js 6.0.0, checked against the original with golden and differential tests. The UI is drawn
on the GPU by [luneui](https://github.com/lune-rs/luneui): **no web engine and no CSS**.

<p align="center">
  <img alt="Luneterm on Windows 11, with the wallpaper showing through the glass: coloured tab groups on the left, a shell on the right" src="docs/images/side-pane.webp" width="100%">
</p>

**Status** (December 2026): version 0.9, in active development. It runs real shells in tabs on all
three systems and updates itself. The builds are unsigned, so each system warns on first launch.

## 🧩 What's in it

- 🪟 **Glass.** The window uses the OS material on macOS and Windows, with a window opacity setting.
  Dark backgrounds that programs draw can let the glass through. Linux gets a solid dark theme.
- 🗂️ **Tabs your way.** A top bar, or a side pane with named, coloured and collapsible tab groups.
  Tabs and groups come back when you reopen the app.
- 👤 **Profiles.** A tab can run in a home folder of its own, with separate dotfiles, shell history and
  git identity. It keeps setups apart; it is not a security boundary.
- 🔔 **Notifications.** Bells and messages from programs (OSC 9 and 777) show as a toast, mark their tab
  and stay in a list until you clear them.
- 🔤 **Type.** RznMono in the terminal, with Nerd Font icons and optional ligatures, and RznSans in the
  UI. Popular monospace fonts on your system can be picked too.
- 🎨 **Details.** Colour palettes, smoothed text, a rounded selection, copy on select, clickable links
  and a scroll bar that hides itself.
- 🔋 **Quiet in the background.** On macOS and Windows it lowers its own priority while unfocused;
  your shells keep theirs.

<table>
  <tr>
    <td width="50%"><img alt="Terminal with the top tab bar" src="docs/images/terminal.webp"><br><sub><b>Top bar</b>: colours, text styles, wide characters, icons</sub></td>
    <td width="50%"><img alt="Notification list" src="docs/images/notifications.webp"><br><sub><b>Notifications</b>: what happened in the tabs you were not watching</sub></td>
  </tr>
  <tr>
    <td width="50%"><img alt="Settings page" src="docs/images/settings.webp"><br><sub><b>Settings</b>: glass, fonts, palettes and behaviour</sub></td>
    <td width="50%"><img alt="Menu" src="docs/images/tab-menu.webp"><br><sub><b>Menu</b>: tabs, groups and profiles</sub></td>
  </tr>
</table>

These are captures of Luneterm 0.9.6 on Windows 11: the blue behind the text is the desktop wallpaper,
showing through the glass.

## 🚀 Install

Download the setup file for your system from the
[**latest release**](https://github.com/Luneterm/luneterm/releases/latest). It installs for your user
only, with no administrator rights.

| System | File | First launch |
|---|---|---|
| **macOS** (Apple silicon) | `…-macos-arm64-setup.dmg` | System Settings > Privacy & Security > Open Anyway |
| **Windows** (x64) | `…-windows-x64-setup.exe` | SmartScreen: More info > Run anyway |
| **Linux** (x86_64) | `…-linux-x64-setup` | `chmod +x` the file, then run it |

Linux needs a Vulkan or OpenGL ES driver, `libxkbcommon` and an X11 or Wayland session. Each file has
a `.sha256` beside it, and the release page says how to check it.

Luneterm looks for updates at launch and once a day, from a signed feed. It downloads one only when
you choose Update, and you can switch the check off in Settings > General.

## 🤖 Control it from a script

`luneterm ctl` lists, opens, closes, focuses and groups tabs in a running Luneterm. It never types into
a tab or reads one, it works only for your own user, and one setting turns it off.

```bash
luneterm ctl tab list
luneterm ctl tab new --cwd ~/code/api --group api --title tests -- cargo test
luneterm ctl status
```

## 🛠️ Build it

Rust comes from `rust-toolchain.toml`; rustup installs the pinned version on first use.

```bash
git clone https://github.com/Luneterm/luneterm && cd luneterm
cargo run -p luneterm            # the app
cargo build --release            # the shipping profile
```

## 📦 Crates

| crate | what it holds |
|---|---|
| `lune-vt` | the VT engine: parser, buffer, input encoders. No dependencies, no `unsafe` |
| `lune-termview` | the GPU grid renderer: glyph atlas, ligatures, selection |
| `lune-pty` | shells on macOS, Linux and Windows (ConPTY) |
| `lune-ui` | the luneui toolkit, pinned by git revision |
| `luneterm` | the app: tabs, profiles, settings, updates, `ctl` |
| `luneterm-ffi` | a C ABI over the engine, to embed it in other apps |
| `lune-vt-conformance` | the golden tests against xterm.js |

Installers and updates come from [lunepack](https://github.com/lune-rs/lunepack).

## 🧪 Developing

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
scripts/check-macos.sh           # the full macOS gate
scripts/check-linux.sh           # format, lints and tests on Linux, in Docker
scripts/bench-vt.sh              # engine throughput next to xterm.js (needs node and pnpm)
```

- [`docs/architecture.md`](docs/architecture.md): crates, threads and extension points
- [`docs/porting-xterm.md`](docs/porting-xterm.md): how the engine port works
- [`docs/glass-styling.md`](docs/glass-styling.md): the layers behind the glass look
- [`docs/updates.md`](docs/updates.md): installers and the signed update feed

## 📄 Licence

[Apache License 2.0](LICENSE-APACHE). Third-party notices are in
[`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md) and [`licenses/`](licenses/).
