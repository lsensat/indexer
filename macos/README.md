# Indexer for macOS

This is a native Rust prototype for keyboard hints in the focused **Finder, Safari, or Brave** window. It runs from the macOS menu bar and uses AppKit and the system Accessibility API. The Windows application already included in this repository has its own build and installer.

## Build and install on a Mac

Use macOS 13 or later with Rust and the Xcode command line tools. The default target is Apple Silicon.

```sh
bash macos/build-app.sh
```

Open `macos/dist/Indexer.app`, or copy it to Applications first. Running the script with `--dmg` also creates `macos/dist/Indexer.dmg`. The app uses an ad-hoc signature for a local prototype. Distribution to other Macs needs a Developer ID signing and notarization workflow.

The crate has no external Rust dependencies. On an Intel Mac, use `INDEXER_MACOS_TARGET=x86_64-apple-darwin bash macos/build-app.sh` with that Rust target installed.

## Try it

1. Open **Indexer → Enable Permissions** from the menu bar, then allow Indexer under **Privacy & Security → Accessibility**. If macOS requests Input Monitoring, allow Indexer there too. Reopen Indexer if the system requests it.
2. Open a Finder, Safari, or Brave window. Press **Control+Shift+Space** to show hints.
3. Type the letters on a badge to activate its control. **Backspace** removes the last typed letter, **F5** refreshes hints, and **Escape** closes the overlay. If macOS uses F5 as a hardware shortcut, press **Fn+F5** or change the binding.
4. Use **Indexer → Settings** to edit the activation shortcut, refresh shortcut, or hint alphabet. Saving applies the new settings immediately. The Settings background uses the system menu material and follows macOS Light and Dark appearance, including transparency preferences. The local settings file is `~/Library/Application Support/Indexer/keyboard.conf`.

Hints cover actionable controls exposed through Accessibility inside the focused window. Switching apps, clicking, or scrolling dismisses the overlay. In Finder, try list view, the toolbar, and the sidebar. In Safari and Brave, try a page with ordinary links, buttons, and text inputs. Brave may take a moment to expose the page after the first activation. Use the refresh shortcut if only browser toolbar controls appear. Controls that an app leaves out of its accessibility tree may need a separate fallback in a later release.

## Verification

Run the portable tests for shortcut validation, hint labels, and overlay geometry with `cargo test --manifest-path macos/Cargo.toml --locked --offline`. A build on a Mac is needed to verify AppKit, permissions, and actual target coverage in the three apps.
