# Qsirch search

A small, fast (unlike web QSirch) desktop app (Rust + [egui](https://github.com/emilk/egui)) for searching the
files and e-mails indexed by **Qsirch** on a QNAP NAS. One screen: type a query,
get a sortable table of results; everything else lives behind a gear icon.

![Qsirch search on Windows](media/qsirch-desktop.jpg)

## Features

- **Search screen**: query box plus a results table with *File name*, *Path*
  (directory only) and *Size* columns.
  - Click a column header to sort: ascending → descending → unsorted (arrow
    shows on the active column). The header stays pinned while rows scroll.
  - Clicking a row copies the file's full path to the clipboard.
  - Cells that truncate show the full value as a hover tooltip.
  - The `×` button clears the query; `Esc` clears it and keeps the focus in the
    field; the field is focused at start-up and after every search, so you can
    retype without clicking.
- **File-type filter**: radio group *All / Videos / Images / Documents* narrows
  the query with a hidden `category:<Type>` token that Qsirch understands.
- **Settings window** (gear icon): server URL, username, password, ignore-SSL
  toggle, plaintext-fallback toggle, dark/light theme, UI and table font sizes.
  Changes apply per session and are written to disk only when you press
  **Save**.
- **Password storage** in the OS keyring (Secret Service: gnome-keyring,
  KWallet, KeePassXC), with an optional mode-0600 plaintext fallback file you
  can disable in settings. Precedence: `--password` flag → stored password →
  `QNAP_PASSWORD` environment variable.
- **Session handling** mirroring the Qsirch API: login endpoint, `QQS_SID`
  cookie session, automatic re-login when the session expires (API error 101),
  redirect-preserving requests, and a session-token cache in
  `~/.cache/qsirchpyqnaptoken`.
- **Command line**: `qsirch-desktop [QUERY] [--url URL] [--user USER]
  [--password PASS] [-k|--insecure]`, with `QNAP_URL`, `QNAP_USER` and
  `QNAP_PASSWORD` as environment fallbacks.

## Prebuilt versions

Ready-to-run binaries for x86-64 live in the repository:

| Platform | File | Notes |
|---|---|---|
| Linux | `dist/linux/qsirch-desktop` | Built and tested on X11 (Cinnamon), also verified through remote X sessions via xrdp |
| Windows | `dist/windows/qsirch-desktop.exe` | Tested on Windows x86-64; GUI subsystem, so no console window opens next to the app |

Both are built from this source with the commands in the build sections below.
The unit tests are platform-independent and run everywhere.

The executables are unsigned: Windows SmartScreen may warn on first run (see
*Installing on Windows*).

## Installing on Linux

1. **Binary on PATH:**

   ```bash
   mkdir -p ~/.local/bin
   cp dist/linux/qsirch-desktop ~/.local/bin/
   ```

   (If you built from source instead, use `target/release/qsirch-desktop`.)

2. **Menu entry.** Install the bundled desktop file; `StartupNotify=true` is
   important: it makes the session hand the new window an XDG activation token,
   which is the only window-activation Cinnamon/Mutter-style window managers
   grant to freshly mapped windows (client-side focus requests are refused by
   their focus-stealing prevention).

   ```bash
   mkdir -p ~/.local/share/applications
   cp packaging/linux/qsirch-search.desktop ~/.local/share/applications/
   ```

3. **Menu icon:**

   ```bash
   mkdir -p ~/.local/share/icons/hicolor/128x128/apps ~/.local/share/pixmaps
   cp packaging/linux/qsirch-search.png ~/.local/share/icons/hicolor/128x128/apps/
   cp packaging/linux/qsirch-search.png ~/.local/share/pixmaps/
   ```

   Then refresh the caches so the menu picks up the new entry and icon:

   ```bash
   update-desktop-database ~/.local/share/applications        # application list
   gtk-update-icon-cache -f -t ~/.local/share/icons/hicolor   # icon cache, if available
   ```

   Both helpers ship with GTK-based desktops (Cinnamon, GNOME, Xfce). If the
   menu still shows a stale entry or a placeholder icon, log out and back in —
   menu and icon caches are loaded per session.

4. **Keyring (recommended).** Make sure a Secret Service provider is running
   and unlocked in your session (gnome-keyring via PAM at login, KeePassXC, or
   KWallet). The settings window shows the active backend and reports keyring
   errors verbatim. Without a reachable keyring the app can fall back to a
   mode-0600 plaintext file — disable that fallback in settings if you prefer
   a session-only password over any plaintext copy.

## Installing on Windows

No installer needed — copy `dist/windows/qsirch-desktop.exe` wherever you
like (e.g. `%LOCALAPPDATA%\Programs\qsirch-search\`) and run it.

- Requires Windows x86-64 (10 or 11).
- The executable is unsigned, so SmartScreen may show *"Windows protected your
  PC"* on first run: *More info → Run anyway*.
- The password is stored in the Windows Credential Manager; settings live in
  `%APPDATA%\qsirch-desktop`.

## Build steps for Linux

Requires a Rust stable toolchain (edition 2024, i.e. rustc ≥ 1.85).

```bash
cargo build --release
```

The binary lands in `target/release/qsirch-desktop`.

- `cargo test` runs the unit tests (no network access needed).
- Live integration tests against a real NAS are opt-in and skip silently
  without configuration: `QNAP_TEST_URL=http://<your-nas>:8080 cargo test --
  --ignored`. No NAS address or credential ever lives in the source.

**Keep `vendor/egui-winit`.** It is a patched copy of egui-winit 0.38.1 that
adds the missing `NamedKey::AltGraph` mapping; without it, AltGr key presses
are misread as cursor-left moves while composing characters. The
`[patch.crates-io]` entry in `Cargo.toml` points at it.

## Build steps for Windows

**On Windows** (with rustup installed):

```powershell
cargo build --release
# → target\release\qsirch-desktop.exe
```

**Cross-building from Linux** (one-time toolchain setup, then the plain cargo
command; the same repository requirements above apply):

```bash
# Debian/Ubuntu:
sudo apt-get install -y gcc-mingw-w64-x86-64
rustup target add x86_64-pc-windows-gnu

cargo build --release --target x86_64-pc-windows-gnu
# → target/x86_64-pc-windows-gnu/release/qsirch-desktop.exe
```

For any Windows target, `build.rs` embeds `packaging/windows/qsirch-search.ico`
and the version metadata into the executable, and `src/main.rs` carries the
GUI-subsystem flag so no console window appears next to the app.

## MacOS

Not implemented beyond the shared core: `src/platform/other.rs` provides the
storage stub (session-only password, or the plaintext fallback file when the
settings allow it), and a proper release would still need an `.icns` built
from `packaging/linux/qsirch-search.png` plus a `.app` bundle step.

## Configuration and data locations

| Path | Contents |
|---|---|
| `~/.config/qsirch-desktop/config.json` | URL, username, TLS-insecure, font sizes, theme, fallback toggle (no secrets) |
| OS keyring, or `~/.config/qsirch-desktop/password` (mode 0600) | the NAS password |
| `~/.cache/qsirchpyqnaptoken` | cached Qsirch session token |

## Privacy

Everything stays local: no telemetry, no analytics, and the only network
traffic is the Qsirch API on the NAS you configure.

## License

Released under the MIT License — see [LICENSE](LICENSE).