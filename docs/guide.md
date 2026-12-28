# Keyboard hints, shortcuts and settings

[← Back to the README](../README.md)

## Using the keyboard

1. Run `Indexer-Setup.exe` and keep **Open Indexer settings** selected. The installer is
   per user and offers optional launch at sign-in. Close Settings when ready.
2. Go to an app you want to navigate and press **Ctrl+Alt+J**.
3. Type the letters shown next to a control. Longer hints narrow as you type.
   Hints prefer the right side of a control, then its left, top or bottom when
   the surrounding space is occupied. Very crowded areas use a nearby fallback.
   To double-click any hint, press **F2** before typing its letters. Press **F2**
   again to cancel the double-click. Change or disable this shortcut under
   **Settings → Keyboard → Double-click key**.
   **Backspace** removes one letter, **F5** refreshes the view, and **Escape**
   exits. When a supported control expands, the hints refresh.
   **Page Up** and **Page Down** scroll the active app and refresh the hints for
   the newly visible area.
4. Press **Shift+Left** or **Shift+Right** while hints are active to switch between open
   apps on the current desktop. Indexer follows the visible order of the main
   taskbar when Windows exposes those app buttons. Closed pins are skipped.
   Several windows from the same app share a stop.
5. Press **Ctrl+Space** from any app to open search directly, or press
   **Space** while hints are active. Results
   share one list ranked with exact matches first, followed by prefixes and
   weaker matches. Use **Up** and **Down** to select, **Enter** to open or
   switch to the app. Picking a result, pressing **Escape**, or clicking
   outside the search window closes it.
6. If a visible control has no hint, press **/** for the click grid.
   Type a cell's hint to zoom in, use the arrow keys to position the crosshair,
   and press **Enter** to click. **Backspace** zooms out, and **/** returns
   to regular hints. After a click Indexer reads the updated view.
7. Open **Indexer** from Start or double-click its icon in the notification
   area. Open **Keyboard** to change activation, refresh, hint letters, app
   switching, or search shortcuts, then choose **Save**.

## Shortcuts and settings

Change **Direct search** in Settings if Ctrl+Space is already used by another
app. Set it to **Off** to release the global shortcut and keep search in hint mode.

The status bar appears immediately above a bottom taskbar on the active
window's monitor when Windows reports one. Otherwise, it stays inside the
active window. Assigned number shortcuts appear there by app name, with website
shortcuts labeled **Link**.

In **Settings → Key layout**, choose QWERTY, AZERTY or QWERTZ to arrange hint
letters around the home row. Windows controls the active keyboard layout.
In the same page, set optional Back, Forward and Last app shortcuts. In
**Keyboard**, the Previous and Next app fields accept Left, Right, F1–F11 or
symbols such as `,`, `.`, `-`, `<`, `>`, `?` and `¿` when the active
Windows layout supports them. Back and Forward rely on the current app
supporting Windows navigation commands. Last app switches between windows
visited using Indexer.

Menu bars, app toolbars near the top of the window, browser tab strips, and
window caption buttons are hidden by default. Use **Menus and toolbars** or
**Window buttons** under **Appearance** to include them. Indexer uses the original
0.1.0 badge placement. It places hints in a single view, starting at each
control's top-left corner. Website links and table cells are discoverable when
the browser exposes them to Windows accessibility. Use the click grid for
visible options a website hides from accessibility.

Open **Settings → Keyboard → App shortcuts** to assign numbers **1–9** and **0**. Choose
**Apps…** on a row to pick from the Windows apps list, or **Browse…** to choose
an application (`.exe`) or Windows shortcut (`.lnk`) yourself. You can also paste
a full `https://` or `http://` address in the field. Choose **Save**.
Press a number while hints are active to focus or launch its app, or to open its
web address in the default browser. Clear a field and save to remove its
assignment. Indexer matches desktop
apps by executable path and can use Windows app IDs for registered apps.
A shortcut that starts an app through a separate launcher may not match the
window's executable.

The activation shortcut accepts Ctrl or Alt, optionally with Shift, plus a letter,
number, or F1–F11. The refresh binding accepts a function key from F1 to F11.
In **Settings → Appearance**, select **Use light theme** and save to switch
the app to light colors. Dark is the default. Enter hex colors like `#00D2FF` for the primary
button, hint background, and hint text. Set the hint size to 12–22 and overlay
dimming to 0–90%. Choose **Save** to apply.

Select a color field to use the swatches beside it, or use **More colors…**
for a custom color. **Randomize colors** chooses a coordinated set of button
and hint colors with readable text. The changes apply when you choose **Save**.

Under **Settings → Profiles**, use **Export YAML…** to save a `.yml` profile with shortcuts, number assignments,
appearance, and the recent-file lookback. Use **Import YAML…** to load a profile
into Settings and choose **Save** to apply it. Configuration is stored in
`%LOCALAPPDATA%\Keyhint\bindings.json` so it survives updates. **Restore defaults**
loads the default shortcuts, appearance, and lookback into the editor for review.

Indexer reads the active window's Windows UI Automation information locally.
Controls that the app exposes can be focused, invoked, selected, toggled, or
expanded. Browser and desktop coverage depends on the controls those apps
expose. Elevated apps and secure Windows screens are outside the supported scope.
