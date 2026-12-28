# Indexer for macOS

A native Rust app, built on `objc2` and AppKit, that runs from the menu bar:

- **Launcher** (Option+Space): applications, files found through Spotlight (including
  synced cloud folders), recently used files and sums.
- **Keyboard hints** (Control+Shift+Space): letters over the controls of the focused
  window. Number keys open apps or websites you assign.
- **Settings**: shortcuts, key layout, hint colors, size and dimming, theme, recent
  files, app shortcuts, and profile import and export.

Type `@a` to search only applications or `@d` only documents. **Settings → Information**
counts what is searchable.

- **Cloud folders:** Indexer reads the names in the folders you tick (Google Drive,
  OneDrive, Dropbox, iCloud Drive), including files that are not downloaded.
- **Gmail and Microsoft mail:** read-only sign-ins kept in the Keychain, local indexes,
  and `@m` search across both.

## Gmail

Open **Settings → Email → Sign in with Google…** and choose the OAuth client JSON of a
Google Cloud **Desktop app** with the Gmail API enabled. The index is
`~/Library/Application Support/Indexer/gmail.db` and is not encrypted. After replacing
the app, macOS may ask to let it use its Keychain item again.

## Microsoft mail

Register an app in [Microsoft Entra](https://entra.microsoft.com/) with the
**Mobile and desktop applications** redirect URI `http://localhost/oauth` and the
delegated permissions **Mail.Read** and **User.Read**. No client secret is needed; your
organization may require an administrator's consent. Enter its Application (client) ID
under **Settings → Email** and choose **Sign in with Microsoft…**.

## Slack and Teams

Enter the app's identifier under **Settings → Messaging** and choose **Connect**. Both
need an app approved by your workspace or organization, set up as described in the
[Windows instructions](../README.md#search-slack-and-teams): Slack's redirect URL is
`http://localhost:48271/oauth`, Teams' is `http://localhost/oauth`. Search with
`@slack`, `@teams` or `@chat`.

**Open results in** lists the installed mail apps. Apple Mail opens the exact message;
with any other choice, results open in Gmail or Outlook on the web.

Not yet ported from Windows: classic Outlook profile search, mail
filters and preview, search from within hints, app switching shortcuts, double-click
hints and storage details. Logic shared with Windows lives in `../core`.

## Build and install

Use macOS 13 or later with Rust and the Xcode command line tools. The default target
is Apple Silicon.

```sh
bash macos/build-app.sh
```

Open `macos/dist/Indexer.app`, or copy it to Applications first. `--dmg` also creates
`macos/dist/Indexer.dmg`. On an Intel Mac, set
`INDEXER_MACOS_TARGET=x86_64-apple-darwin` with that Rust target installed.

The app has an ad-hoc signature. A downloaded copy is quarantined, so macOS refuses to
open it until you run `xattr -dr com.apple.quarantine /Applications/Indexer.app`.
Giving it to other people needs Developer ID signing and notarization.

## Try it

1. The two global shortcuts work at once. **Option+Space** opens the launcher. Move with
   the arrows, press **Return** to open, **Option+Return** to show the item in Finder,
   **Escape** to close. Return on a sum copies the result.
2. Hints need permission: choose **Enable Permissions** from the menu bar icon and allow
   Indexer under **Privacy & Security → Accessibility** (and Input Monitoring if asked),
   then quit and reopen it.
3. In any app, **Control+Shift+Space** shows hints. Type the letters on a badge.
   **Backspace** removes a letter, **F5** (or **Fn+F5**) refreshes.
4. Settings are stored in `~/Library/Application Support/Indexer/keyboard.conf`.

After replacing the app, macOS may treat it as new even though Indexer still appears
under Accessibility. Remove it from that list and add it again.

## Verification

`cargo test -p indexer-macos -p indexer-core` covers the settings, hint geometry and
launcher ranking on any system. `Indexer.app/Contents/MacOS/indexer-macos --snapshot
<folder>` builds every window without permissions and saves pictures of them.
