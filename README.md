# Indexer for Windows

An early [macOS app](macos/README.md) provides a launcher and Finder, Safari, and Brave keyboard hints.

Indexer is a Rust tray app that puts keyboard hints over accessible controls in
the active Windows 11 window.

## Use it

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

In **Settings → Search → Cloud folders**, enable each provider whose synced
folders you want in file search. Indexer checks for OneDrive, Google Drive,
Dropbox, Box, and iCloud Drive. Use **Choose folder** if your provider's
location was missed. Save applies these choices. Indexer scans file names and
dates in the background without opening file contents. It checks for changes
about every two minutes. Turning a provider off removes its entries from
Indexer's index, reclaims the disk space used by those entries, and hides
matches under its known paths from file search.

**Settings → Information** shows the most recent successful sync overall,
each index's last successful sync in local time, and the item counts and
storage used by Indexer's local indexes, including Slack and Teams. Use
**Sync now** beside a configured source to refresh that index on demand.
The Windows Search catalog is maintained separately.

File results show **Modified** and **Created** in local time. File matches
are ordered by newest modification first, using creation time when Windows
has no modification date. App matches retain their ranking by name.
Search shows recently modified files when the query is empty. Set **Recent file
lookback** to 0–365 days under **Settings → Search**. The default is 7 days and 0 hides the recent
files list. Typing a name searches files of any age on indexed local drives. If
the index has no matches or cannot be queried, Indexer makes a brief search in
Desktop, Documents, Downloads, Pictures, Music, and Videos. Remote paths are
excluded.

To search classic Outlook mail, open **Settings → Search → Email accounts** and choose
**List Outlook inboxes** to see names from the active Outlook profile. Enter
the inbox names to include, separated by semicolons, enable classic Outlook
inbox search, and choose **Save**. Indexer builds or refreshes a local index
of those inboxes in the background. Settings shows the number of messages
processed during the run, then the saved index count. The index stores
subjects, sender names, received dates, and Outlook IDs on disk at
`%LOCALAPPDATA%\Keyhint\outlook-index.sqlite3`. Message bodies and
attachments stay in Outlook. Saving a smaller selection removes excluded
inboxes from the index. Disabling Outlook search and saving clears the index.

Choose **All account folders** to include the mail folders in each selected
account, including Sent and Archive. An Online Archive shown as a separate
store in Outlook can be selected by name. Settings shows the saved count for
each selected account.

Indexer automatically checks for changes about once a minute while Indexer
and classic Outlook are running. It compares Outlook’s lightweight folder
tables with the saved index and only writes new or changed emails and removes
entries that left the selected folders. **Include Inbox subfolders** extends
coverage to folders below Inbox. Indexer counts mail in the selected folders
that Outlook makes available. Other folders and older messages held only on
the server may account for a larger mailbox total in Outlook.

Use **Ctrl+Space** and type `@m invoice` or `@mail María` for email,
`@a` or `@app` for apps, and `@d` or `@doc` for local files other than app
and mail files. Unprefixed queries search apps and files. Use `*` to browse
matches, `*.pdf` for PDF files, or `*.exe` for executables in unprefixed search.
The older email aliases `@o` and `@outlook` search classic Outlook only.
Type `?? amazon` and press **Enter** to search with the open browser's
configured search engine. Indexer uses the browser active when search opens,
or the most recent supported browser window. If none is open, Indexer opens
the default browser configured in Windows. The search opens in a new tab.
App, file, and mail search ignore accents when matching names and text.
The search footer shows the scope shortcuts while the box is empty. Broad
wildcard searches can display up to 200 matches.
Indexer shows saved subject and sender matches as soon as the local lookup
finishes. Outlook can supplement those results with word-prefix matches
in message bodies when Instant Search is available. The picker shows up to
90 matches, newest first, with subject, sender, received date, and inbox
columns. Press **Enter** to open the selected message in classic Outlook.
Indexer automatically previews the selected email beside the search window.
Use **↑/↓** to move between emails, **Page Up/Page Down** or the mouse wheel
over the preview to scroll it, **Enter** to open the message, or **Esc** to
close search. The preview shows the sender, recipients, subject, and plain-text body.
Indexer reads the selected message from classic Outlook on demand. Preview
text stays out of the search index. The preview emphasizes the message
headers and makes web and email addresses clickable. From, To, and Cc
names link to their email addresses when Outlook provides them. Hover over
a linked name to see the address, or click it to start a new message. The
Cc line appears only when the message has Cc recipients.
Use the funnel beside a mail query to choose **All words** or **Exact phrase**,
the field, the received date, and attachment filters. **All words** matches
unquoted terms in any order and is the default when you open search.
The funnel’s **Exact phrase** mode applies to the free text for that search
session. You can also type
`@m ecoembes in the body over the past 7 days with attachments`.
The commas in `@m ecoembes in body, last week, with attachments` are optional.
Type **@m** or **@mail** to see up to 13 filter suggestions on one line beneath
the search box. Start typing a filter to narrow the choices, use **←/→** to move
through them, and press **Tab** to insert the selected filter. Suggestions stay
available after you add a filter. For example, choosing **today** removes the
other date choices until you clear it. Use a comma after a field value to start
another filter. English and Spanish filters can be mixed in the same query, such as `@m ecoembes en el cuerpo last week con adjuntos`. Accents are optional
in filter phrases. You can spell out the supported day counts, as in
`last seven days` or `últimos treinta días`.
Use double quotes for an exact phrase. For example,
`@m "ecoembes invoice" ruy last seven days` requires the phrase
`ecoembes invoice` and the term `ruy`, in either order.
Use `from:` or `sender:` for sender names, `to:` for names on the To line,
`cc:` for names on the Cc line, and `subject:` for subject text. For example, type
`@m from: Luis subject: "Ecoembes invoice" date: 2026-12-10`. The `date:`
filter accepts an ISO date (YYYY-MM-DD) or a phrase such as `last seven days`.
The Spanish aliases are `remitente:`, `para:`, `asunto:`, and `fecha:`.
**Last week** means the preceding seven days. Outlook Instant Search supplies body matches without
copying message bodies into the index. Attachment filtering uses a flag
from Outlook. Older index entries gain that flag on their next refresh.
Use **Save** in Email accounts to apply a new inbox selection. If two accounts
have the same Outlook display name, give them distinct names to select them.

### Sign in with Google

Indexer supports one Gmail account alongside classic Outlook. To set up the
connection, enable the [Gmail API](https://console.cloud.google.com/apis/library/gmail.googleapis.com)
in a Google Cloud project, configure its OAuth consent screen with the
`https://www.googleapis.com/auth/gmail.readonly` scope, and create an OAuth
client of type **Desktop app**. If your consent screen is in Testing, add
your Gmail address as a test user. Google expires refresh tokens for external
apps in Testing after seven days with this scope. For a public release, follow
[Google’s verification requirements](https://developers.google.com/workspace/gmail/api/auth/scopes).

Download the desktop client JSON from Google Cloud. In **Settings → Search → Email accounts**,
click **Sign in with Google…**, choose that file, and grant read-only access in your
browser. Keep the downloaded JSON out of the repository. Indexer protects the
saved credentials with Windows DPAPI for your Windows user account.

Settings shows Gmail sync progress and the indexed message count. The first
sync covers mail including Sent and archived messages, excluding Spam and
Trash. Later syncs check for changes about every two minutes while Indexer is
running. The email headers and searchable plain-text bodies are stored locally
in `%LOCALAPPDATA%\Keyhint\gmail-index.sqlite`. Indexer stores attachment
presence for filtering and leaves the attachment files in Gmail. **Disconnect**
removes the saved sign-in and local Gmail index. To revoke the Google grant,
remove access from your Google Account settings.

### Sign in with Microsoft

Indexer can use one Microsoft account directly alongside Google and your
classic Outlook profile. Register an app in
[Microsoft Entra](https://entra.microsoft.com/) for the account types you want
to support. To cover both work or school accounts and personal Microsoft
accounts, select the registration audience that allows both. Add a
**Mobile and desktop applications** redirect URI of `http://localhost/oauth`.
Under Microsoft Graph API permissions, add the delegated permissions
**Mail.Read** and **User.Read**. A desktop app registration needs no client
secret. Organization policy can require administrator consent.
[Microsoft’s desktop sign-in guide](https://learn.microsoft.com/en-us/entra/identity-platform/scenario-desktop-app-registration)

In **Settings → Search → Email accounts**, select **Sign in with Microsoft…**.
Enter the Application (client) ID and choose **Continue to Microsoft…**. Indexer uses read-only Graph requests and
stores searchable headers and plain-text bodies in the local Microsoft index.
It checks each accessible mailbox folder for changes in the background.
**Disconnect** clears the local credentials and index. Use the Microsoft
account permissions page to revoke the grant.

### Search Slack and Teams

Open **Settings → Search → Messaging**. Connect each account, check its
indexing box, and save. Use `@slack` or `@teams` to search one service
and `@chat` to search both. Search by message text, sender, or conversation
name. Double quotes match a phrase. **Enter** opens the selected message
using its provider link. If either local index is unavailable, `@chat`
shows results from the other source and names the unavailable one.

Each provider connects one identity at a time. Indexer checks the available
history in the background, including threads, channels, group chats, and
direct messages returned by the provider. Workspace permissions, retention,
and rate limits determine what the provider returns. Use **Sync now** for
an immediate refresh. Indexer saves each page and its checkpoint together,
so a restart resumes the current sync. Later syncs fetch changes where the
provider exposes them. A full history check runs approximately weekly to
pick up changes such as edits or deletions of older Slack messages and first
replies to older Slack threads. Save with a source unchecked to clear its message
index. Disconnect also clears its saved connection. OAuth credentials
use Windows user encryption. Message text and metadata are stored in the
local SQLite index under your Windows profile.

- **Slack.** Choose **Connect Slack** and sign in to your workspace. The
  button is available when an approved Slack registration is configured.
  Indexer can also reuse the public app ID from an existing Slack connection.
- **Teams.** Choose **Connect Teams** and sign in with your work or school
  account. The button is available when an approved Teams registration is
  configured or when Indexer can reuse the registration for an existing
  Teams or Microsoft mail connection.

#### Configure Slack sign-in for a build or workspace

Use a workspace-authorized Slack app with PKCE enabled and register
`http://localhost:48271/oauth` as its redirect URL. Add the user scopes
`channels:read`, `channels:history`, `groups:read`, `groups:history`,
`im:read`, `im:history`, `mpim:read`, `mpim:history`, and `users:read`.
Set `INDEXER_SLACK_CLIENT_ID` to the app's public Client ID when building
Indexer or in the Windows environment before starting it. A build-time
registration takes precedence over runtime settings. Slack uses PKCE for
this desktop sign-in flow.

#### Configure Teams sign-in for a build or organization

Register Indexer as a public desktop app in Microsoft Entra. Under
**Mobile and desktop applications**, register the redirect URI
`http://localhost/oauth`. Add delegated Microsoft Graph permissions
`User.Read`, `Chat.Read`, `Team.ReadBasic.All`,
`Channel.ReadBasic.All`, and `ChannelMessage.Read.All`. An administrator
must grant consent for channel-message access.

Set `INDEXER_TEAMS_CLIENT_ID` to the Application (client) ID when building
Indexer or in the Windows environment before starting it. For a
single-tenant registration, also set `INDEXER_TEAMS_TENANT_ID` to the
Directory (tenant) ID. Leave that setting empty for a multi-tenant
registration. A build-time registration takes precedence over runtime
settings. Both IDs are public identifiers and the desktop app uses PKCE
without a client secret.

### Choose a mail app

In **Settings → Search → Email accounts**, choose an app in **Open results in** and
select **Save**. Indexer lists installed apps and puts recognized mail clients
first, including Outlook and Spark. This setting determines how Indexer
opens a result when it can identify the exact message in the preferred app.

Use **@m** or **@mail** to search all connected sources with the same
filters. The plain-text preview follows the selected email. **Enter** opens messages
indexed from the classic Outlook profile in Outlook. Indexer can also open a
Google or Microsoft result in classic Outlook when the same mailbox and
Internet Message-ID can be verified in the local Outlook index. Google and
Microsoft results otherwise open in their web inboxes.

If Spark is your preferred app, enable **Spark Settings → AI Agents →
Setup CLI** once and give Spark's CLI **Read** access to the relevant mail
accounts. Leave Spark running. On Windows, the CLI's `spark.exe` must be on
your PATH. **Enter** searches the account in Spark and opens a private link
only when Indexer can verify the exact message ID. Indexer uses read-only
lookup commands and accepts Spark's native message links.
[Spark CLI setup](https://sparkmailapp.com/help/spark-cli/getting-started-with-spark-cli)

If Spark is unavailable or the lookup is inconclusive, **Enter** uses the
provider's web link. For a classic Outlook item without a web link, Indexer
shows a one-time plain-text preview in your default browser. That preview is
served on your PC and stays out of the web and off disk.

Indexing and previews use read-only access and leave read status, labels,
and messages unchanged.

Press **Ctrl+Enter** on a file result to open its containing folder in File
Explorer. For apps with a resolved executable, it opens the executable's folder.

Type arithmetic such as `12 * (4 + 3)` directly in search. Press **Enter**
to copy the result. You can lead with `=` to explicitly use the calculator.

Indexer loads the Windows apps list in the background at startup and refreshes it
every five minutes. App matches can appear before the file lookup completes.
The app catalog has a 512 KiB memory budget and uses disk for larger catalogs.
Windows Search maintains the disk-backed file index. Indexer keeps up to six
short-lived file query results, with a total 128 KiB memory budget.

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

## Test

```powershell
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

GitHub Actions runs these on Windows, and the macOS crate's checks on macOS, for
every push and pull request.

If `bindings.json` cannot be read, Indexer copies it to `bindings.invalid.json`,
starts with default settings and leaves the local indexes as they are.

## Sign-in setup

A build that carries its own app registrations signs in straight through the browser, on
Windows and macOS alike. Without them, the apps ask for a Google OAuth file or an
application ID. Register once:

- **Google:** in [Google Cloud Console](https://console.cloud.google.com/), enable the
  Gmail API, set up the consent screen with the `gmail.readonly` scope and create an
  OAuth client of type **Desktop app**. Note its client ID and client secret.
- **Microsoft:** in [Microsoft Entra](https://entra.microsoft.com/), register an app for
  organizational and personal accounts, add the **Mobile and desktop applications**
  redirect URI `http://localhost/oauth` and the delegated permissions **Mail.Read** and
  **User.Read**. Note its Application (client) ID.

For the builds made by GitHub Actions, add these under the repository's **Settings →
Secrets and variables → Actions**. For local builds, set them as environment variables
before running Cargo.

| Name | Kind |
|---|---|
| `INDEXER_GOOGLE_CLIENT_ID` | variable |
| `INDEXER_GOOGLE_CLIENT_SECRET` | secret |
| `INDEXER_MICROSOFT_CLIENT_ID` | variable |
| `INDEXER_SLACK_CLIENT_ID`, `INDEXER_TEAMS_CLIENT_ID`, `INDEXER_TEAMS_TENANT_ID` | variables, optional |

The values end up inside the apps, where anyone with a copy can read them; desktop
sign-in is designed for that. Reading Gmail is a restricted Google permission. While the
consent screen is in **Testing**, only listed test users can sign in, and they must do
so again every seven days. Publishing it without verification shows a warning and allows
up to 100 users. Wider distribution needs Google's verification.

## Build

Use a Windows x64 Rust MSVC toolchain and the MSVC and Windows SDK build
libraries. To create the installer, use NSIS 3 and put its compiler on your path.

```powershell
cargo rustc --release --locked -- -C target-feature=+crt-static
New-Item -ItemType Directory -Force dist
makensis .\installer\indexer.nsi
```

The app is built to `target\release\indexer.exe` and the installer to
`dist\Indexer-Setup.exe`.
