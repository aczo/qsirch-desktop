# Qsirch search

A small desktop app (Rust + [egui](https://github.com/emilk/egui)) for searching the
files and e-mails indexed by **Qsirch** on a QNAP NAS. One screen: type a query,
get a sortable table of results; everything else lives behind a gear icon.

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

## Building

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

## Installing on Linux

1. **Binary on PATH:**

   ```bash
   mkdir -p ~/.local/bin
   cp target/release/qsirch-desktop ~/.local/bin/
   ```

2. **Menu entry.** Install the bundled desktop file; `StartupNotify=true` is
   important: it makes the session hand the new window an XDG activation token,
   which is the only window-activation Cinnamon/Mutter-style window managers
   grant to freshly mapped windows (client-side focus requests are refused by
   their focus-stealing prevention).

   ```bash
   mkdir -p ~/.local/share/applications
   cp packaging/qsirch-search.desktop ~/.local/share/applications/
   ```

3. **Menu icon:**

   ```bash
   mkdir -p ~/.local/share/icons/hicolor/128x128/apps ~/.local/share/pixmaps
   cp packaging/qsirch-search.png ~/.local/share/icons/hicolor/128x128/apps/
   cp packaging/qsirch-search.png ~/.local/share/pixmaps/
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

## Platforms

Built and tested on **Linux** (X11 with Cinnamon; also verified through remote
X sessions via xrdp). The unit tests are platform-independent and run
everywhere.

Windows and macOS have not been tested. The UI layer (egui/eframe) and the
HTTP layer (reqwest) are cross-platform, so porting concentrates on the few
pieces that assume a Linux desktop:

1. **Password storage** — `src/settings.rs` speaks the freedesktop Secret
   Service (gnome-keyring / KWallet) over D-Bus, which is Linux-only. Use the
   Windows Credential Manager (`keyring` crate or the `windows` crate) on
   Windows and the Keychain (`security-framework`) on macOS, hidden behind the
   same small API (`load_password` / `save_password` / `clear_password`) and
   gated with `#[cfg(target_os = "linux")]`.
2. **Window focus** — the start-up focus retry and the `StartupNotify=true`
   desktop entry exist for X11 window managers with focus-stealing prevention.
   Windows/macOS activate new windows normally, so those parts simply do not
   apply; the in-app focus retry works unchanged everywhere.
3. **Icons** — embed the icon into the executable/bundle: on Windows via a
   `build.rs` using `winres`/`embed-resource` (`.ico` derived from
   `packaging/qsirch-search.png`); on macOS build a `.app` bundle with an
   `.icns` (from `iconutil`) referenced by `Info.plist`.
4. **Build** — with rustup installed, `cargo build --release` produces
   `qsirch-desktop.exe` (Windows) or a plain executable (macOS, optionally
   wrapped into a `.app` with `cargo-bundle`/`cargo-packager`). There are no
   other Linux-specific build dependencies.

Expect the usual porting effort — conditional compilation for the keyring
backend, per-platform icons and manual smoke testing; none of it is covered by
CI here.

## Configuration and data locations

| Path | Contents |
|---|---|
| `~/.config/qsirch-desktop/config.json` | URL, username, TLS-insecure, font sizes, theme, fallback toggle (no secrets) |
| OS keyring, or `~/.config/qsirch-desktop/password` (mode 0600) | the NAS password |
| `~/.cache/qsirchpyqnaptoken` | cached Qsirch session token |

## Privacy

Everything stays local: no telemetry, no analytics, and the only network
traffic is the Qsirch API on the NAS you configure.
