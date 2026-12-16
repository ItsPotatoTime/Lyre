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
| Seafile | Server address, email, password | Every library of the account (see below) |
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
- **Disconnect** (right-click the card) removes both, the drive's pins and its
  cached files.

## Opening files

A file opened from a drive is downloaded once and kept in a cache folder
(`Lyre/cloud` under the local app data, `~/Library/Caches` or
`$XDG_CACHE_HOME`), one folder per drive with an index beside it.

- Opening it again asks the drive whether the file changed (its entity tag,
  else its checksum, else its time and size). If not, the kept copy opens with
  no download. If it did, it is downloaded again.
- Saving the file in its app puts it back on the drive.
- A copy edited here that has not gone back up yet (the drive was offline) is
  never overwritten: it goes up the next time the file opens. When the file also
  changed on the drive, the drive's version is kept beside it as
  "name (cloud copy)" and Lyre says so.
- When the drive does not answer, the kept copy opens with a note that it may be
  out of date.
- Renames, moves and deletes made in Lyre move or drop the kept copies.
- **Clear cached files** on a drive's menu (its card, or its pin in the
  sidebar) shows how much the copies take and removes them after a
  confirmation. Copies edited here and not back on the drive yet are kept.

A drive file's right-click menu matches a local file's: **Open with** lists the
apps for its type, and the Windows items turned on in **Customize context
menu** are offered. Each runs on the kept copy, refreshed first. Windows items
that would act on the copy as a file of this computer (Delete, Rename,
Properties, Copy as path and the like) are left out. **Copy path** copies the
drive address Lyre's address bar opens.

## Google Drive setup

A release built with Lyre's own Google client (see
[the maintainers' section](#lyres-own-google-client)) needs no setup: **Add a
cloud drive**, **Google Drive**, **Sign in with Google**. The steps below are
the fallback, behind **Use my own client ID**, and the only way in for a build
without the built-in client.

Google lets a desktop app reach Drive only through an OAuth client. Your own is
free, takes about five minutes, and is done once: every later Google account
only needs **Sign in**. The add dialog walks through the same steps with an
**Open** button for each page.

1. **Create a project.** Open
   [console.cloud.google.com/projectcreate](https://console.cloud.google.com/projectcreate).
   **Project name**: `Lyre` (any name works). Press **Create**, wait a few
   seconds, and check that Lyre is the project shown at the top left.
2. **Turn on the Google Drive API.** Open
   [the Drive API page](https://console.cloud.google.com/apis/library/drive.googleapis.com)
   and press **Enable**. If the button says **Manage**, it is already on.
3. **Set up Google Auth Platform.** Open
   [Branding](https://console.cloud.google.com/auth/branding). If it says
   *Google Auth Platform not configured yet*, press **Get started**:
   **App name** `Lyre`, **User support email** your Gmail, **Next**;
   **Audience** External, **Next**; **Contact information** your Gmail, **Next**;
   tick *I agree to the Google API Services: User Data Policy*, **Continue**,
   **Create**.
4. **Add yourself as a test user.** Open
   [Audience](https://console.cloud.google.com/auth/audience). Under **Test
   users** press **Add users**, type the Gmail whose Drive you want in Lyre, and
   press **Save**. Leave **Publishing status** at **Testing**: **Publish app**
   also wants an app home page, privacy policy and terms of service on a domain
   you own, and refuses with *you must complete your configuration on the
   Branding page* until they are there. In Testing, Google ends a sign-in after
   7 days; the drive's card then shows **Sign in again**, which keeps the
   drive, its nickname and its pins.
5. **Create a Desktop app client.** Open
   [Clients](https://console.cloud.google.com/auth/clients) and press **Create
   client**. **Application type**: Desktop app. **Name**: `Lyre`. Press
   **Create**, and copy the **Client ID** and **Client secret** into Lyre.
   Google shows the secret only once; **Download JSON** keeps a copy.
6. **Press Sign in with Google** and choose the Gmail you added as a test user.
   Google says *Google hasn't verified this app*: press **Continue** (or
   **Advanced**, then **Go to Lyre (unsafe)**). Tick *See, edit, create, and
   delete all of your Google Drive files* if it is not ticked, and press
   **Continue**. Lyre picks the answer up on a random `127.0.0.1` port and
   shows the signed-in address.

What the sign-in can answer, and what Lyre says:

| Google says | Why | What to do |
| --- | --- | --- |
| Error 403: access_denied, the app is being tested | The account is not a test user | Step 4 |
| access_denied after pressing Cancel | The sign-in was refused | Sign in again |
| admin_policy_enforced | A work or school account whose admin blocks such apps | Use a personal Gmail |
| org_internal | The app's audience is Internal | Make it External (step 3) |
| The Drive box left unticked | Lyre got no access to files | Sign in again and tick it |

Lyre asks for the `https://www.googleapis.com/auth/drive` scope, uses PKCE, and
checks the `state` it sent. A Testing app takes up to 100 test users, which is
plenty for one person's own registration.

Google's own Docs, Sheets, Slides, Forms and Drawings have no file to download;
opening one opens the document itself in the browser, signed in as the drive's
account. Lyre looks up its Drive id once and remembers it. If Drive no longer
has it, Lyre says so and opens a Drive search for its name instead.

## Lyre's own Google client

For maintainers. Lyre can carry a Google OAuth client of its own, so people only
press **Sign in with Google**. It is read at compile time from two environment
variables and is never committed: the repository is public.

1. In a Google Cloud project of the Lyre maintainers, follow steps 1 to 3 and 5
   above (project, Drive API, Google Auth Platform, a **Desktop app** client).
2. For anyone beyond 100 test users the app has to be **In production**, and
   **Publish app** needs an app home page, a privacy policy and terms of service
   on a domain the maintainers own, added under **Branding** and **Authorized
   domains**. Until Google verifies the app, people see *Google hasn't verified
   this app* and the app is limited to 100 users. The Drive scope is restricted,
   so verification includes a yearly third-party security assessment.
3. Locally, set the values in the shell or in `.env.local` at the repository
   root (Bun loads it for `bun dev`; git ignores it):

   ```
   LYRE_GOOGLE_CLIENT_ID=<client id>
   LYRE_GOOGLE_CLIENT_SECRET=<client secret>
   ```

4. For releases, add both as repository secrets with the same names (GitHub,
   Settings, Secrets and variables, Actions). `release.yml` passes them to the
   build on every platform. A build without them still succeeds and falls back
   to **Use my own client ID**.

What this protects, and what it cannot:

- The values never reach the repository, settings, logs or snapshots. A test
  (`no_google_client_credentials_are_committed`) fails if a real client id or
  secret shows up in any tracked file.
- Each drive remembers whether it signed in through the built-in client, and
  refreshes through the same one. Tokens stay in the system keychain.
- A desktop client's secret is not secret from anyone holding a release:
  Google treats installed-app secrets as public, since they can be read out of
  any binary. PKCE and the loopback redirect are what protect a sign-in. Someone
  who extracts it can only start sign-ins under Lyre's name, which each person
  still has to approve.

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

## Seafile

A Seafile drive is the whole account. Sign in with the server address, your
email and your password. Lyre exchanges the password for a sign-in token at
once and keeps only the token, never the password. Accounts with two-factor sign-in
cannot be linked yet.

The drive opens to every library you can reach: your own, those shared with
you (marked with a share arrow) and your groups' (marked with two people).
Open a library and it works like any folder: copy, move, open, save back,
pins and favorites. Files and folders live inside libraries, so the drive's
root only lists them; libraries themselves are created, renamed and removed in
Seafile. Two libraries with the same name both show, numbered, but only the
first opens until one is renamed in Seafile.

An encrypted library shows a padlock. Opening it asks for its password once;
tick **Remember it** to keep the password in the system keychain so it opens
by itself next time. Seafile decrypts the library on the server for your
sign-in, as its web app does.

Right-click a library for its **Sync mode** (see Syncing a folder below).

Drives linked to a single library before this keep working as they are.

## Syncing a folder

Any folder on a drive, or any Seafile library, can be kept as a real folder on
this computer. Right-click it and choose **Sync mode** > **Sync to a folder on
this PC**. Lyre suggests `Lyre Sync/<drive>/<folder>` in your home folder; any
other folder works, except a whole drive, your home folder itself, system
folders, Lyre's own data, or a folder inside or around another synced one. A
folder that already has files asks once more: its files are merged with the
drive's.

From then on changes on either side reach the other: Lyre looks at the folder
here every few seconds and asks the drive every minute, or at once with **Sync
now**. Every other folder stays **Cloud only**: its files are downloaded when
opened and go back up when saved.

Nothing is lost along the way:

- A file changed on both sides is kept twice: the drive's version under its
  name, yours as "name (conflict from <this PC> <date>)". **Show conflicts**
  finds them.
- A file deleted on the drive goes to the Recycle Bin here, not away. A file
  deleted here goes to the drive's own trash (Google Drive, OneDrive, Dropbox,
  Seafile); on other drives Lyre first keeps a copy in its data folder, under
  `Lyre/sync/backups`.
- An edit on one side wins over a delete on the other.
- More than a few deletions at once, more than half the folder, stop the sync
  until you choose **Delete the files** or **Bring the files back** in the
  folder's menu. A synced folder that disappeared (an unplugged drive) stops it
  too.
- A file still being written, or open in a program that writes to it, waits.

The drive card shows how its synced folders stand, files carry a small mark
(in step, waiting, conflict), and the rail lists each synced folder under its
drive. **Pause sync** stops it; choosing **Cloud only** again stops it for good
and asks whether to keep the folder here (the default) or move it to the
Recycle Bin.

Limits: sync runs only while Lyre is open, and picks up where it left off at
the next start. Changes upload and download whole files. Google Docs, Sheets
and other Google-only files are not synced. On Windows, drive names that
cannot be file names here (such as `a:b`) are left out. An encrypted Seafile
library syncs once its password is remembered. Lyre does not yet notice when
its window comes back to the front; use **Sync now**.

## Deleting

A delete on Google Drive, OneDrive, Dropbox or Seafile goes to the service's own
trash, and the dialog says so. WebDAV, S3 and SFTP have no trash, so the dialog
says the delete is permanent.

## Platforms

- Windows and Linux are built and tested. macOS is not tested.
- SFTP is offered on Linux and macOS only: OpenDAL's SFTP backend drives the
  system `ssh` through a control socket, which Windows does not have.
