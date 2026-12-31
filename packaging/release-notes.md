An open-source database IDE for PostgreSQL, MySQL, MariaDB, SQLite and DuckDB, with an MCP server you can trust with real databases. What changed: [CHANGELOG.md](https://github.com/dolphinep/dbreak/blob/main/CHANGELOG.md).

Already on 0.1.1 or later? **About DBreak → Check for updates…** (macOS: **DBreak → Check for Updates…**) downloads and installs a new release for you.

## Download

| | File |
|---|---|
| macOS 11+ (Apple Silicon and Intel) | `DBreak-macos-universal.dmg` |
| Linux x86_64 | `DBreak-linux-x86_64.AppImage` or `DBreak-linux-x86_64.tar.gz` |
| Windows 10+ x64 (experimental) | `DBreak-windows-x64-setup.exe` (installer) or `DBreak-windows-x64.zip` (no install) |

Every build includes DuckDB (open CSV, Parquet and JSON files). Check a download against `SHA256SUMS`:

```sh
shasum -a 256 -c SHA256SUMS --ignore-missing    # macOS
sha256sum -c SHA256SUMS --ignore-missing        # Linux
```

## First launch on macOS

This release is not signed by Apple yet, so macOS blocks the first launch.

1. Open the `.dmg` and drag DBreak to Applications.
2. Open DBreak once. macOS says it cannot verify it. Click **Done**.
3. System Settings → Privacy & Security → scroll to "DBreak was blocked" → **Open Anyway** → confirm.
   (macOS 14 and older: right-click DBreak in Applications → **Open** → **Open**.)

Or in Terminal: `xattr -dr com.apple.quarantine /Applications/DBreak.app`

You do this once per downloaded version.

## Linux

`chmod +x DBreak-linux-x86_64.AppImage` and run it. It uses the system's OpenGL, X11 / Wayland, OpenSSL 3 and D-Bus (`libxkbcommon`, `libssl3`, `libdbus-1`); without FUSE, run it with `--appimage-extract-and-run`.

## Windows (experimental)

Run `DBreak-windows-x64-setup.exe`. It installs for your user only, so it needs no administrator; a newer installer updates it in place, and uninstalling (Settings → Apps) keeps your settings. The `.zip` is the same app without installing: unzip and run `dbreak.exe`. SmartScreen warns about an unknown publisher: **More info → Run anyway**. The terminal and some paths are untested on Windows.

## Something broke?

Open an issue: https://github.com/dolphinep/dbreak/issues — include the version from **About DBreak** (click the logo).
