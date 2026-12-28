# Search

[← Back to the README](../README.md)

## Files and sync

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

## More search actions

Press **Ctrl+Enter** on a file result to open its containing folder in File
Explorer. For apps with a resolved executable, it opens the executable's folder.

Type arithmetic such as `12 * (4 + 3)` directly in search. Press **Enter**
to copy the result. You can lead with `=` to explicitly use the calculator.

Indexer loads the Windows apps list in the background at startup and refreshes it
every five minutes. App matches can appear before the file lookup completes.
The app catalog has a 512 KiB memory budget and uses disk for larger catalogs.
Windows Search maintains the disk-backed file index. Indexer keeps up to six
short-lived file query results, with a total 128 KiB memory budget.

## Email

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

## Choose a mail app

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
