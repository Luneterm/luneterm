Luneterm {version}, a glass terminal for Windows, macOS and Linux.

## Installing

Download the setup file for your system from the assets below. Luneterm installs for your user
(no administrator rights) and then updates itself: Settings > General checks for updates at launch
and once a day (switch it off there); Settings > About has a "Check for updates" button. An update is downloaded
when you choose Update, and "Restart to update" closes all shells.

## These builds are unsigned

There is no Apple Developer ID, no notarization and no Windows Authenticode signature, so each
system warns on first launch.

**macOS** (Apple silicon only; `luneterm-{version}-macos-arm64-setup.dmg`). Open the disk image and
run Install Luneterm. The `.dmg` is attached a few minutes after the release is published; if it is
not on the page yet, wait, or use the zip below. On first launch macOS may refuse to open the installer
or the app; go to System Settings > Privacy & Security and choose Open Anyway.

Alternative: `luneterm-{version}-macos-arm64-setup.zip`. Unzip it and move `Luneterm.app` to
`/Applications` or `~/Applications` (updates work from those two places). Or remove the quarantine
flag in a terminal:

    xattr -dr com.apple.quarantine /Applications/Luneterm.app

**Windows** (x64; `luneterm-{version}-windows-x64-setup.exe`). Run it. If SmartScreen appears,
choose More info, then Run anyway. It installs to `%LOCALAPPDATA%\Programs\Luneterm` and adds a
Start menu entry.

**Linux** (x86_64; `luneterm-{version}-linux-x64-setup`). Make it executable (`chmod +x`) and run it;
it installs under `~/.local/share` with a `luneterm` command in `~/.local/bin` and a desktop entry.
It needs glibc {glibc} or newer, an X11 or Wayland session, a Vulkan or OpenGL ES driver, `libxkbcommon` and, on X11,
`libxkbcommon-x11` (Debian: `libxkbcommon-x11-0`).
Linux has no glass effect: it uses an opaque dark theme.

## Profiles

A tab can run in a profile: a home folder of its own, with its own dotfiles, shell history and git
identity. Create one in Settings > Profiles, then pick it from the arrow beside New Tab. A new
profile loads your shell startup files (Windows: your PowerShell profile) from your real home unless
you choose otherwise; git and cloud sharing stay off until you turn them on.

A profile is **not a security boundary**. Every tab runs as your user and can read your real home,
and ssh (`~/.ssh`), most of the environment Luneterm was started with (access
tokens included), the system credential store (Windows and Linux) and, on Windows, `%APPDATA%` are
shared by every profile. On macOS each profile has its own keychain (empty password, unlocked when a
profile tab opens), so programs can keep their own logins there. A variable that a shared startup file builds from `$HOME`
and exports still points into your real home.

A tool installed under your home may not be found in a profile tab. For Rust, add this line to your
real `~/.zshenv` (or your shell's own shared startup file):

    export RUSTUP_HOME="$HOME/.rustup" CARGO_HOME="$HOME/.cargo"

Delete Profile erases the profile's home folder, with its history, keys and logins.

## Checking a download

Each setup file has a `.sha256` file beside it. Put both in one directory, then:

    shasum -a 256 -c <file>.sha256                    # macOS
    sha256sum -c <file>.sha256                        # Linux
    Get-FileHash <file> -Algorithm SHA256             # Windows: compare with the .sha256 file

Third-party licences travel with each build: `licenses/` beside the binary, and
`Luneterm.app/Contents/Resources/licenses` on macOS; the installer and updater components carry
theirs in `lunepack-NOTICES.txt` (macOS: `Contents/Resources/`).
