# Indexer for macOS

A native Rust app, built on `objc2` and AppKit, that runs from the menu bar:

- **Launcher** (Option+Space): applications, files found through Spotlight, and sums.
- **Keyboard hints** (Control+Shift+Space): letters over the controls of the focused
  **Finder, Safari or Brave** window.

It does not yet have the Windows app's mail, chat or cloud search. Logic shared with
Windows lives in `../core`.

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

1. Choose **Enable Permissions** from the menu bar icon and allow Indexer under
   **Privacy & Security → Accessibility** (and Input Monitoring if asked). Then quit
   and reopen it. Both global shortcuts need this.
2. **Option+Space** opens the launcher. Type, move with the arrows, press **Return** to
   open, **Option+Return** to show the item in Finder, **Escape** to close. Return on a
   sum copies the result.
3. In Finder, Safari or Brave, **Control+Shift+Space** shows hints. Type the letters on
   a badge. **Backspace** removes a letter, **F5** (or **Fn+F5**) refreshes.
4. **Settings** changes the shortcuts and hint letters. They are stored in
   `~/Library/Application Support/Indexer/keyboard.conf`.

After rebuilding, macOS may treat the app as new. Remove it from Accessibility and add
it again if the shortcuts stop working.

## Verification

`cargo test -p indexer-macos -p indexer-core` covers the settings, hint geometry and
launcher ranking on any system. `Indexer.app/Contents/MacOS/indexer-macos --snapshot
<folder>` builds every window without permissions and saves pictures of them.
