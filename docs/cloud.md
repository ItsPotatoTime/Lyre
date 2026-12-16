# Cloud drives

The rail's **Cloud** place lists the online storage you have linked, one card
per drive. Open a card and the drive reads like any folder: breadcrumbs, Back
and Forward, Up, the address bar, sorting, the views and search by name all work
there. Copy, cut, paste and drag move files between drives and between a drive
and this computer.

Lyre reaches the services through [OpenDAL](https://opendal.apache.org). Every
request runs on a worker thread, so a slow or offline drive shows a spinner and
then an error with **Try again**; the window never waits on the network.

## What can be linked

| Service | Sign-in | Notes |
| --- | --- | --- |
| Google Drive | Browser, with your own app registration | Any number of accounts |
| OneDrive | Browser, with your own app registration | Personal and work accounts |
| Dropbox | Browser, with your own app | |
| WebDAV / Nextcloud | Server address, user name, app password | ownCloud and any WebDAV server too |
| Seafile | Server address, email, password, library | |
| S3-compatible | Endpoint, region, bucket, access keys | Amazon S3, Backblaze B2, MinIO, Wasabi, R2 |
| SFTP | Server, user name, key file | Linux and macOS only (see below) |

Several accounts of the same service sit side by side. Give each a nickname
(right-click the card, **Rename**, or F2) so they are easy to tell apart; the
nickname is what the rail, tabs and breadcrumbs show.

## Where things are kept

- The list of drives, their nicknames and non-secret settings (server address,
  bucket, user name) are in Lyre's settings file.
- Passwords, keys and sign-in tokens are only in the system keychain: Windows
  Credential Manager, the macOS Keychain, or the Secret Service (GNOME Keyring,
  KWallet) on Linux, under "Lyre cloud drives".
- **Disconnect** (right-click the card) removes both, and the drive's pins.
- Files opened from a drive are downloaded to a cache folder (`Lyre/cloud` under
  the local app data, `~/Library/Caches` or `$XDG_CACHE_HOME`). Saving the file
  in its app puts it back on the drive.

## Google Drive setup

Google lets a desktop app reach Drive only through an OAuth client its user
registers. It is free and takes about five minutes, and it is done once: every
later Google account only needs **Sign in**. The add dialog walks through the
same steps with a button that opens each page.

1. **Create a project.** Open
   [console.cloud.google.com/projectcreate](https://console.cloud.google.com/projectcreate),
   sign in with any Google account and create a project. The name does not
   matter.
2. **Turn on the Drive API.** Open
   [the Drive API page](https://console.cloud.google.com/flows/enableapi?apiid=drive.googleapis.com)
   with the new project selected and press **Enable**.
3. **Set up the consent screen.** Open
   [Google Auth Platform](https://console.cloud.google.com/auth/overview) and
   press **Get started**. Under **Branding**, give the app a name and your email.
   Under **Audience**, choose **External**, then press **Publish app** so the
   status reads **In production**. In Testing, Google ends every sign-in after 7
   days. Personal mode only lets the account that created the project sign in,
   so it cannot hold a second Google account.
4. **Create a Desktop app client.** Under
   [Clients](https://console.cloud.google.com/auth/clients) press **Create
   client**, choose **Desktop app**, and press **Create**. Copy the client ID and
   the client secret.
5. **Paste them into Lyre and press Sign in with Google.** The browser opens on
   Google's sign-in. Google says it has not verified the app: it is your own
   app, so press **Advanced**, then **Go to (your app's name)**, then
   **Continue**. Lyre picks the answer up on a random `127.0.0.1` port and shows
   the signed-in address.

Lyre asks for the `https://www.googleapis.com/auth/drive` scope, uses PKCE, and
checks the `state` it sent. An unverified app can be used by up to 100 Google
accounts, which is plenty for one person's own registration.

Google's own Docs, Sheets and Slides have no file to download; opening one sends
the browser to Drive's search for its name.

## OneDrive setup

1. In [Microsoft Entra app registrations](https://entra.microsoft.com/#view/Microsoft_AAD_RegisteredApps/ApplicationsListBlade)
   press **New registration**. Allow personal and work or school accounts, and
   add the redirect URI `http://localhost` as a **Public client/native** platform.
2. Under **Authentication**, set **Allow public client flows** to **Yes**.
3. Copy the **Application (client) ID** into Lyre. Leave the secret empty.

## Dropbox setup

1. [Create an app](https://www.dropbox.com/developers/apps/create) with
   **Scoped access** and **Full Dropbox**.
2. On **Permissions**, tick `files.metadata.read`, `files.content.read`,
   `files.content.write` and `account_info.read`, then **Submit**.
3. On **Settings**, add `http://localhost:53682/` under Redirect URIs, and copy
   the App key and App secret into Lyre.

## WebDAV and Nextcloud

Use an app password rather than the account's own: in Nextcloud it is under
Settings > Security > Devices & sessions. The server address is the WebDAV root,
for Nextcloud `https://<server>/remote.php/dav/files/<user>`.

## Deleting

A delete on Google Drive, OneDrive, Dropbox or Seafile goes to the service's own
trash, and the dialog says so. WebDAV, S3 and SFTP have no trash, so the dialog
says the delete is permanent.

## Platforms

- Windows and Linux are built and tested. macOS is not tested.
- SFTP is offered on Linux and macOS only: OpenDAL's SFTP backend drives the
  system `ssh` through a control socket, which Windows does not have.
