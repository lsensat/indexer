# Indexer

**Find anything on your PC from one search box, and use your apps without touching the mouse.**

Indexer is a small Windows 11 app, written in Rust, that waits in the notification
area until you call it.

> **macOS:** a version is in development. See [what works so far](#macos-in-development).

Your things are spread out: files on disk and in cloud folders, emails in one app,
messages in Slack or Teams. Instead of opening each one and searching there,
press **Ctrl+Space**, type what you remember, and open the result with **Enter**.

It does three things:

- **[Search](#-search)** your apps, files, email and chat messages at once.
- **[Shortcuts](#-shortcuts)** open your favourite apps and websites with one number.
- **[Keyboard hints](#️-keyboard-hints)** let you click buttons and links by typing letters.

## 🔍 Search

The main feature. Press **Ctrl+Space** from any app and a search box appears.
Results from everywhere share one list, and you can narrow it with a prefix:

| Find | Type |
| --- | --- |
| Apps and files | `invoice` |
| Apps only | `@app spark` |
| Documents only | `@doc budget` |
| Email (Outlook, Gmail, Microsoft) | `@mail María` |
| Slack and Teams messages | `@chat release` |
| A sum | `12 * (4 + 3)` |
| Something on the web | `?? amazon` |

### What you get

- **Files and apps.** Apps are matched by name, and files are listed newest first.
  Before you type, you see the files you changed recently.
- **Cloud folders.** Include the synced folders of OneDrive, Google Drive, Dropbox,
  Box and iCloud Drive.
- **Email.** Search classic Outlook, one Gmail account and one Microsoft account
  together, with a preview of the selected message beside the results.
- **Chat.** Find Slack and Teams messages by text, sender or conversation.
- **Accents don't matter**, so `maria` finds *María*.

### Narrow down your email

Add filters in plain words, in English or Spanish:

```text
@mail from: Luis subject: invoice
@mail ecoembes last week with attachments
@mail "ecoembes invoice" last seven days
```

Type `@mail` and press **Tab** to pick a filter from the suggestions.

Use **↑ ↓** to select, **Enter** to open, **Ctrl+Enter** to open the folder, and **Esc** to close.

➡️ [Everything about search](docs/search.md) · [Connect your accounts](docs/accounts.md)

## ⚡ Shortcuts

Open your favourite apps and websites with a single number.

1. Go to **Settings → Keyboard → App shortcuts**.
2. Give each number (**1–9** and **0**) an app or a web address, then **Save**.
3. Press **Ctrl+Alt+J**, then the number.

If the app is already open, Indexer switches to it. If not, it starts it.

## ⌨️ Keyboard hints

For when your hands are already on the keyboard. Press **Ctrl+Alt+J** and
letters appear next to the buttons and links of the active window. Type the
letters of the one you want, and Indexer clicks it for you.

How many controls get a hint depends on what each app makes available to Windows.
The click grid covers the rest.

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

1. Run `Indexer-Setup.exe`. It installs for your user only and can start at sign-in.
2. Press **Ctrl+Space** to search your apps and files.
3. To search email or chat, connect your accounts in **Settings**. Some need an app
   registration first: see [Connect your accounts](docs/accounts.md).
4. Make it yours: shortcuts, hint letters, colours, and a light or dark theme.

## Privacy

- Search indexes are stored on your PC, with no Indexer server in between.
- Email access is read-only: your messages, labels and read status don't change.
- Cloud folders are scanned by file name and date, without opening your files.

## macOS (in development)

The [macOS version](macos/README.md) is still in development. So far it has a launcher for apps, files and sums,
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
