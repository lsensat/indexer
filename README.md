# Indexer

**Find anything on your PC from one search box, without touching the mouse.**

Press **Ctrl+Space** in any app, type a few letters, and press **Enter**.
Indexer is a small tray app for Windows 11, written in Rust.

## 🔍 Search

The main feature. One box for:

| Find | Type |
| --- | --- |
| Apps and files | `invoice` |
| Apps only | `@app spark` |
| Documents only | `@doc budget` |
| Email (Outlook, Gmail, Microsoft) | `@mail María` |
| Slack and Teams messages | `@chat release` |
| A sum | `12 * (4 + 3)` |
| Something on the web | `?? amazon` |

- Exact matches come first.
- Accents don't matter.
- Recent files show up before you type anything.
- Email can be filtered by sender, subject, date and attachments, in English or Spanish.
- Cloud folders (OneDrive, Google Drive, Dropbox, Box, iCloud Drive) can be included.

Use **↑ ↓** to select, **Enter** to open, **Ctrl+Enter** to open the folder, and **Esc** to close.

➡️ [Everything about search](docs/search.md) · [Connect your accounts](docs/accounts.md)

## ⚡ Shortcuts

Open your favourite apps and websites with a single number.

1. Go to **Settings → Keyboard → App shortcuts**.
2. Give each number (**1–9** and **0**) an app or a web address, then **Save**.
3. Press **Ctrl+Alt+J**, then the number.

If the app is already open, Indexer switches to it. If not, it starts it.

## ⌨️ Keyboard hints

Press **Ctrl+Alt+J** and letters appear next to the buttons and links of the
active window. Type the letters to click.

| Key | What it does |
| --- | --- |
| **Space** | Open search |
| **Shift+← / →** | Switch between open apps |
| **/** | Click grid, for anything without a hint |
| **F2** | Double-click the next hint |
| **Page Up / Down** | Scroll |
| **Esc** | Close |

➡️ [Full keyboard and settings guide](docs/guide.md)

## Get started

Run `Indexer-Setup.exe`. It installs for your user only and can start at sign-in.
The main shortcuts, the hint letters and the colours can be changed in Settings.

## Privacy

- Search indexes are stored on your PC.
- Email accounts are read-only: Indexer never changes your messages.

## macOS

An early [macOS version](macos/README.md) has a launcher for apps, files and sums,
plus keyboard hints for Finder, Safari and Brave. It does not search mail, chat or
cloud folders yet, and has no number shortcuts.

## For developers

### Test

```powershell
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

GitHub Actions runs these on Windows, and the macOS crate's checks on macOS, for
every push and pull request.

If `bindings.json` cannot be read, Indexer copies it to `bindings.invalid.json`,
starts with default settings and leaves the local indexes as they are.

### Build

Use a Windows x64 Rust MSVC toolchain and the MSVC and Windows SDK build
libraries. To create the installer, use NSIS 3 and put its compiler on your path.

```powershell
cargo rustc --release --locked -- -C target-feature=+crt-static
New-Item -ItemType Directory -Force dist
makensis .\installer\indexer.nsi
```

The app is built to `target\release\indexer.exe` and the installer to
`dist\Indexer-Setup.exe`.
