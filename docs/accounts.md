# Connect your accounts

[← Back to the README](../README.md)

## Sign in with Google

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

## Sign in with Microsoft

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

## Search Slack and Teams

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

### Configure Slack sign-in for a build or workspace

Use a workspace-authorized Slack app with PKCE enabled and register
`http://localhost:48271/oauth` as its redirect URL. Add the user scopes
`channels:read`, `channels:history`, `groups:read`, `groups:history`,
`im:read`, `im:history`, `mpim:read`, `mpim:history`, and `users:read`.
Set `INDEXER_SLACK_CLIENT_ID` to the app's public Client ID when building
Indexer or in the Windows environment before starting it. A build-time
registration takes precedence over runtime settings. Slack uses PKCE for
this desktop sign-in flow.

### Configure Teams sign-in for a build or organization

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
