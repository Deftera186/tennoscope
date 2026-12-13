# TennoScope privacy policy

TennoScope is a desktop app for Warframe, published by Deftera186. It has no server and no
accounts of its own, and it sends nothing to its developer: no telemetry, analytics or crash
reports. This policy covers what TennoScope reads on your computer, what it keeps there, what it
sends to other services and why, and how to delete it.

## You choose what it may read

On first start TennoScope asks for an access mode, and it does not look at Warframe until you
confirm one. You can change the mode at any time in Settings, under **Warframe access**. Lowering
it stops whatever the lower mode does not allow.

Companion reads nothing from Warframe. The saved collection and prices work in every mode, and so
do linking a warframe.market account, reading and removing your orders, and **Market status**.
Listing or changing orders, and flagging orders that no longer match your collection, need Full.

Overlay adds:

- whether Warframe is running;
- `EE.log`, Warframe's log file, to notice relic missions and their reward screens, and the Ducat
  Kiosk;
- the pixels of the monitor Warframe is on (on some Linux desktops, every monitor), cut down to
  the game window: every two seconds or more often during a relic mission, for up to 45 minutes,
  and while the Ducat Kiosk is open. Tesseract, a text-recognition program that runs on your
  computer, reads the item names in them. Captured frames stay in memory. The small crop that
  Tesseract reads is written to your temporary folder and deleted after the read. If Tesseract
  is missing, which can happen on Linux, those crops stay there until your system clears that
  folder.

Full adds read-only access to Warframe's memory, for two things:

- the account ID and nonce of your current game session, which TennoScope sends to Digital
  Extremes to download your inventory;
- on a relic reward screen, the rewards your squad's relics produced.

On Linux, at each relic reward screen, Full also tells the kernel to forget which of Warframe's
memory pages have changed, so that it can find the rewards the game writes next. This changes
nothing in the game's memory.

On a relic reward screen, Warframe writes the account IDs of your squad to `EE.log`. In Overlay
and Full, TennoScope keeps them in memory while that screen is open, to put the reward cards in
the order the screen shows them, and Full uses them to find each player's reward in memory.
TennoScope never shows them, writes them to disk or sends them.

In every mode, TennoScope never writes to Warframe's memory or files, never sends input to the
game and never redirects its traffic.

## What it sends, and to whom

| Service | When | What TennoScope sends | Why |
| --- | --- | --- | --- |
| Digital Extremes (`mobile.warframe.com`) | Full mode, while Warframe is running | Your account ID and nonce | To download your inventory |
| warframe.market (`api.warframe.market`) | During a relic mission and on its reward screen, and when you ask for live prices in your collection | The item's name | To learn the lowest price that sellers in game are asking |
| relics.run | At launch, and when you change the access mode, if the saved collection prices are more than a day old | A date | To download a daily file of warframe.market prices, which prices your collection |
| warframestat.us (`api.warframestat.us`) | At each inventory sync, and when Overlay or Full starts without a saved item catalog | Nothing about you | To download item names and ducat values |
| GitHub (`raw.githubusercontent.com`) | In Overlay and Full, when the saved relic tables are missing or more than a day old | Nothing about you | To download relic tables |
| GitHub (`raw.githubusercontent.com`) | When the app window shows an item picture | The picture's file name | To show the picture |
| GitHub (`github.com`) | At launch, at most once a day unless you untick **Check for updates daily** in Settings; when you press **Check now** or tick **Check for updates daily**; and when you turn beta builds on or off under **Pre-releases** | Nothing about you | To learn whether a new version is out. AppImage and Windows installs also download it from there when you choose to install it |

warframe.market also receives what the next section describes, and only after you link an
account.

Each service sees your IP address, as with any connection. Digital Extremes,
warframe.market and GitHub publish privacy policies:
[Digital Extremes](https://www.warframe.com/privacy),
[warframe.market](https://warframe.market/privacy) and
[GitHub](https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement).
HTTPS requests to warframe.market and relics.run name TennoScope and its version. GitHub counts
how many times each release file is downloaded and shows those totals, not who downloaded them.

On Windows, if Microsoft Edge WebView2 is missing, the installer downloads it from Microsoft.
The **Open an issue** and **Open release page** buttons open GitHub in your browser.

## Optional: a warframe.market account

Linking a warframe.market account is optional. To link, sign in with your warframe.market email
and password, or paste a token, which TennoScope checks with warframe.market. The email and
password go to warframe.market once, in exchange for a token, and TennoScope keeps neither.

While an account is linked, TennoScope uses the token to:

- read your orders and, in Full, flag listings for items you no longer own or that offer more
  than you hold;
- in Full, list an order when you ask, sending its item, price, quantity and visibility, and its
  rank, variant or per-trade count for items that have one, and change an order's price or
  quantity when you ask;
- remove an order when you ask;
- hold the status you pick under **Market status** (Online, In game or Invisible) over a
  connection to `ws.warframe.market`, for as long as TennoScope runs. warframe.market shows
  Online and In game to other users. With **Follow the game** ticked, TennoScope shows you in
  game while it sees Warframe running, which needs Overlay or Full, and online otherwise.
  **Offline** closes the connection.

To match your orders to your collection, TennoScope also downloads warframe.market's public item
list, without the token.

Unlinking removes the token from the credential store and TennoScope's database, and closes that
connection. It does not sign the token out at warframe.market, so the token stays valid there
until warframe.market expires it.

## What stays on your computer

Everything TennoScope keeps stays on your computer. Most of it is in:

- Windows: `%APPDATA%\io.github.deftera186.tennoscope` and
  `%LOCALAPPDATA%\io.github.deftera186.tennoscope`
- Linux: `~/.local/share/io.github.deftera186.tennoscope`, or the same folder name under
  `$XDG_DATA_HOME` if you set it

Those folders hold:

- your access mode and your other settings;
- your inventory as of the last Full sync, and a record of each sync: when it ran and the item
  count;
- the item catalog, relic tables and prices, so they work offline;
- TennoScope's log: what it did and when, such as finding Warframe, the reward names it read,
  the results of syncs, price lookups and warframe.market requests, and errors. It rotates at
  5 MiB and deletes its oldest files;
- report folders you create with **Save logs** (the five newest are kept);
- the app window's browser data: some of your settings, the state of update checks, and any
  item pictures the window caches.

Apart from the log and the report folders, nothing here expires: each file is kept until a newer
copy replaces it or you delete it, and the sync record grows by one entry per sync.

On Linux desktops where TennoScope captures the screen through the desktop's screen-sharing
dialog, it keeps the permission you grant there in `~/.config/tennoscope/screencast.token`
(under `$XDG_CONFIG_HOME` instead, if you set it), readable only by you, so the dialog does not
have to ask again.

The warframe.market token goes into your system's credential store, Windows Credential Manager
or the Secret Service keyring on Linux, under a name that contains `warframe-market-token`.
Where no credential store is available, as on some Linux desktops, it goes into TennoScope's
database file instead, which other programs running as you can read. The Orders screen shows
which one holds it, and TennoScope moves the token into the credential store once one is
available.

TennoScope never stores your account ID or nonce, your warframe.market email or password, or
other players' account IDs, and none of those, nor the token, appear in its log. The one
exception is the copy of `EE.log` that **Save logs** writes, described below: it holds whatever
Warframe wrote there, account IDs included.

## Diagnostics you share yourself

- **Copy diagnostics** puts a summary on your clipboard, with your home folder and user name
  removed and nothing from `EE.log`.
- **Save logs** writes a report folder on your computer with that summary, copies of
  TennoScope's log and, in Overlay and Full once TennoScope has found Warframe's log, a copy of
  `EE.log` with email and IP addresses removed (shortened IPv6 addresses can remain). Nothing
  else is removed from those copies, so read the folder before you post it.
- **Open an issue** opens GitHub's issue form in your browser.

Nothing from these leaves your computer unless you paste or attach it yourself.

## Deleting your data

- Unlinking warframe.market removes the token from the credential store and from the database
  file. The removed bytes can stay in the database file's unused space until SQLite reuses it;
  deleting TennoScope's folders removes them.
- To delete everything else, quit TennoScope and delete the folders listed above, and on Linux
  `~/.config/tennoscope` (or `$XDG_CONFIG_HOME/tennoscope`) if it exists.
- On Windows, the uninstaller deletes those folders if you tick **Delete the application data**.
  The box is unticked by default, and a silent uninstall (`uninstall.exe /S`) leaves the folders
  in place.
- Removing a Linux package or the AppImage leaves the folders in place. Delete them yourself.
- No uninstaller removes the warframe.market token from the credential store. Unlink before
  uninstalling, or delete the entry whose name contains `warframe-market-token` from Windows
  Credential Manager or your keyring.

TennoScope has no accounts, so there is no TennoScope account to delete. Your Warframe account is
held by Digital Extremes and your warframe.market account by warframe.market, and their sites
explain how to delete them.

## Security

- Every connection uses TLS: HTTPS, and a secure WebSocket for **Market status**.
- The inventory request goes to one fixed address and refuses redirects, so the account ID and
  nonce cannot be forwarded anywhere else. warframe.market account requests refuse redirects
  too.
- The token never appears in TennoScope's logs or error messages, and it lives in the system
  credential store where one exists.

Report security problems privately, as
[SECURITY.md](https://github.com/Deftera186/tennoscope/blob/main/SECURITY.md) describes.

## Changes and questions

This policy lives in the TennoScope repository, and its history there shows every change. Ask
questions in [GitHub issues](https://github.com/Deftera186/tennoscope/issues).
