# FreeInk Cloud: design

Approved on 2026-12-26 with every recommendation of section 13. Baseline: FreeInk 1.16.1 (`9470df7`, the commit of the tag).

- Stage 1, the server and `freeink-sync`: done.
- Stage 2, the desktop app (section 10): done, and in FreeInk since 1.17.0.
- Stage 3, recovery and ownership of data: done, and in FreeInk since 1.18.0.
- Stage 4, hardening for a public server, and a protocol that stays: done on 2026-12-27. It is the last one. Section 14 lists the known limits.

This document says what is built and why. Section 15 lists what changed since the approval. [PROTOCOL.md](PROTOCOL.md) has the details that a client needs.

## 1. Summary

- The server is an ordered, versioned store of **encrypted** pages and files. It cannot read notes.
- Clients merge. The server accepts a change only if it builds on the newest version (optimistic concurrency).
- A page is the unit of transfer and history. An item (stroke, text, picture) is the unit of merging.
- One Rust binary, one SQLite file for metadata, one folder or S3 bucket for encrypted objects.
- Cloud is off by default. When it is off, the app and its library stay exactly as they are today.

## 2. What the code really does

Confirmed:
- Notes are in SQLite (`freeink.db`), one row per page, as page JSON. PDFs and Word files are in the table `pdfs`.
- Edits replace items and share the unchanged ones with undo (`Arc::make_mut`).

Corrections that shape the design:
- **Pages almost never have an id, even new ones.** Only "duplicate page" sets one, and undo removes it (`state/notes.rs:76`). Rows are keyed by position, so inserting a page in front rewrites every row after it (tested).
- **Item ids of old notes are not stable.** They are random at each opening and saved only when that page is edited (tested).
- `.freeink` files are written with ids, but opening one discards them and creates a new note id. Restoring a backup therefore makes second copies.
- Item ids are unique only within a note: every welcome note has the same ones.
- **Unknown fields are lost** when their page is edited. **An unknown item kind keeps the whole note from opening**, though its row stays untouched (both tested).
- Pictures are base64 inside the page JSON, so one new stroke rewrites the photo beside it.
- A Word note is one whole `.docx`, stored again under a new id after every save.
- A password-protected PDF is stored unlocked and re-saved. "Byte for byte" can only mean the file FreeInk stored.
- Deleting a note is immediate and permanent. Only the daily copies still have it.
- **The pixel eraser cuts a line in pieces** (`split_ink`). The first piece keeps the id, the others get random ones, so nothing tells that they were one line.
- Undo restores all pages of a note, so it would silently remove changes that arrived from another device.
- Saving runs on the UI thread. The open note lives in memory and would overwrite rows changed behind its back.
- Daily copies of `freeink.db` may go to a USB drive or cloud folder, so **keys and tokens must never be in that file**.

## 3. Data model

- **Note**: the existing UUID. **Page**: a permanent UUID, new for the app. **Item**: the existing id, unique within its note.
- **Part**: what gets a version. A note has one manifest part (title, created, folder, page order, list of files) and one part per page.
- **Revision**: a random id made by the client, the server's sequence number and time, the device, and the objects that it needs. Every revision names its files itself, so any one can be restored alone.
- **Object**: at most 8 MiB of ciphertext, immutable, named by its SHA-256, private to one account.
- Large files are lists of objects. The list and the file's key are inside the encrypted parts that show the file.
- A Word file of more than 1 MB is cut where its pictures begin and end, and each piece has a key of its own. So versions share what is the same (section 12).
- Pictures leave the page JSON on the wire and become files. Clients put them back, so the local format does not change.
- The modified time travels in each part, so edits on different pages never collide in the manifest.

Ids for old data:
- Items without an id get one derived from their content and their count on the page. Two copies of a library then agree.
- Pages without an id get one derived from **their content** and the count of equal pages before them, once, when cloud is turned on. Two copies of a library are normal: the Store app begins with a copy of `freeink.db`. An id made of the position would mix the ink of different pages as soon as one copy has a page more. Now the worst case is a page that is there twice, because one copy had changed it.
- The id of a page also depends on the account key. The server sees it, and must not learn from it which pages are blank or show a known PDF.
- The first merge has no common version, so it compares content and ignores ids that differ. `same_content` in `state/files.rs` already works this way.

Pieces of a line:
- A piece gets the id of its line and a number: `s` stays `s`, and the others are `s/1`, `s/2`. Stage 2 changes that in the app.
- The merge treats all pieces of a line as one item. If both sides changed it, one side stays as a whole, and the other goes to the history. Pieces of both sides together would fill what each had erased.

- An untouched welcome note is not uploaded.

## 4. Synchronization

Three approaches:
- **Revision log only**: simple, but the last writer wins and ink is lost. Rejected.
- **Revision log with optimistic concurrency**: every device ends at the server's newest version, so convergence does not depend on clever merging. **Recommended.**
- **CRDT** (`yrs` is already used inside the Word engine): merges by itself and suits live editing. But it needs a second data format, grows with every deletion, must be compacted by clients under encryption, and duplicates notes imported twice. Not now.
- Live collaboration stays feasible: items with ids that are replaced as a whole can be sent as small live messages between page revisions. It will need a protocol addition and perhaps a migration.

Push:
1. Upload missing objects: `PUT /v1/objects/{sha256}`. Repeating one is harmless, and resuming means asking which are missing.
2. `POST /v1/push` with all changed parts of one note. It is one database transaction, all or nothing.
3. The push says how far the client has seen this account (`seen`), and in which era of the server. The server refuses it if the note changed since, if the era is another one, or if an object is missing. Otherwise it assigns one sequence number.
4. A retry with the same revision ids gets the same answer, so there is no separate table for idempotency.

Pull:
- `GET /v1/changes?after=N` lists the newest revision of each changed part. After a month offline, a page is downloaded once, not once per edit.
- Sequence numbers are per account and assigned in the transaction. Client clocks are only displayed, never used for order.
- The answer carries a **digest of all newest revisions**. If the client's differs, it compares everything. This detects missed changes and bugs.
- It also carries the **era** of the server, a random number that is new after every restore from a backup. The client then compares everything, too. Sequence numbers jump ahead at the same time, so none is used twice.
- When the server lost a revision that a client has, the client sends it again. If the server went back to an older revision of the same part, that is the common version, and the client's is newer. A digest alone could not tell which one is older.
- Deleting leaves a **permanent mark**: a revision without content, for the note and for each page. It never expires, so a device that was away for years learns of it instead of bringing the note back.
- **Clients wait for news**: `changes` with `wait=25` is answered when another device pushes, or after 25 s. It is a usual request, so every proxy knows it, and one that is cut is simply asked again. WebSockets and server-sent events would save some requests, but need code of their own on both sides, and some proxies hold them back.
- While they wait, the server does not touch the database: a push wakes the requests of its account. At most 20 of one account wait. An open one takes 36 KB of memory (2,000 of them 70 MB, and 0.3 % of one core).
- One account cannot hold up the others: its requests use the database one after the other. The daily clean-up goes in steps of at most 500 versions and leaves half of the time to requests. With 100,000 versions of one account, another one waited 0.45 s at worst before, and under 0.1 s now.
- A client that hears of a push then looks for changes as always. Without `max_wait` in `GET /v1/server`, the server is older, and the client asks now and then.

Merge, on the client, from common version, local and remote:
- Added on either side: keep both. Deleted on one side and untouched on the other: delete.
- Deleted on one side, edited on the other: keep the edited one. The same rule brings back a deleted note.
- Pages that both sides together deleted, each of them some: all of them stay, because a note has at least one page.
- Same item erased on both sides: keep all eraser marks. That holds as long as the line is in one piece. For a line that was cut, see section 3.
- The order of items and pages is that of the server, and what is new here stays behind the thing that it followed. If only this side moved things, its order counts.
- Same text edited on both sides: keep both texts.
- Same note moved to two folders: the one on the server stays, and nobody is told. A folder is a place, and nothing that somebody wrote is lost.
- Same item moved or recolored on both sides: the version already on the server stays. The other page version is uploaded to history as a conflict copy, and the user is told.
- "Make room" on a PDF changed the layout while the other side drew: do not guess. Keep the second version as an extra page.
- Word files cannot be merged: keep the second one as a note "(other version)", as FreeInk already does for linked files.

Interruptions:
- Changes are recorded by **SQLite triggers** in the same transaction as the save, with the page's last synced text. An older FreeInk still records its edits after a rollback. I tested this with today's `NotebookStore`. Section 10 says what the save code must do so that this stays cheap.
- Triggers and sync tables live in `freeink.db`, so a restored daily copy brings back content and position together. They are created only when cloud is turned on.
- Pages of a deleted note stay queued until the server has them.
- A download is applied only when a note is complete, in one transaction.

Unknown data:
- Unknown fields are merged back from the last synced text before a push. The client also keeps what the program made of that text, so they survive an update of the program that knows more of them.
- A known limit: right after such an update, and before the next look for changes, the program shows no value for a new field. If the user sets one then, it replaces the one from another device without a warning. The old one is still in the history. This is never ink: items that the program did not know come back whole.
- Unknown items are held back from the app, kept, and never treated as deleted. The user is asked to update.

## 5. Encryption

Conventional server-side encryption:
- Easier: password reset by email, server search, thumbnails, web access.
- But the operator, a stolen server or a leaked backup exposes every note.

End-to-end encryption (**recommended**):
- **Recovery**: a forgotten password needs the recovery code. Without it, the cloud copy is lost for good. Notes on any computer remain, because FreeInk is local first.
- **Web**: possible, but weaker, and we must say so. The browser gets its program from the server again with every visit. So **whoever controls that server, or breaks into it, can serve a page that sends the password and all keys away**, to one user only and without a trace. For that user, encryption then protects against a stolen disk or backup, but not against the operator. A new password does not help afterwards, because the account key never changes: that user needs a new account. The desktop app does not have this problem: its updates are signed and do not come from the cloud server. An installed phone app is like the desktop app.
- **Search**: no loss today, the app only searches its own list. Server-side handwriting search is ruled out.
- **Sharing**: the derived key of a note cannot be changed, so it is never given away. A link has a key of its own, and a copy of the newest pages that is encrypted with it: section 16. Writing together with another person would need a random key for the note, which goes to the public key of that person and is replaced to take access away. That is a new algorithm byte, not a new format, and not built.
- **Collaboration**: the server relays messages it cannot read, and clients do the compaction.
- **Deduplication**: only within one account. The key of a file comes from its content **and the account key**, so nobody can tell whether two people have the same file. A key made of the content alone is rejected, because it reveals who has a known file.
- **Resumable uploads** work: encrypting the same content for the same place gives the same bytes, also on another device and after a crash.

Scheme:
- One random account key. The key of each note is derived from it and the note id, that of each link from it and the link id, and the key of each file from it and the hash of the content. No other key has to be stored or can get lost.
- Password → Argon2id (64 MiB, 3 passes) → one half signs in, the other unlocks the account key. The server never sees the password.
- The recovery code unlocks the same key. Changing the password re-encrypts one key, not the notes.
- XChaCha20-Poly1305 from RustCrypto. The crate had an NCC audit in 2020; the X variant was not named in its scope.
- Note, part and revision id are authenticated, so the server cannot swap pages. An algorithm byte allows later change.
- Pages are compressed before encryption.

The server still sees: user name, IP address, device names, number and size of notes and pages, which part changed and when. Of a link it also sees which note it belongs to, until when it lives, how often and from which addresses it is opened. It stores and logs none of the last two.

## 6. Threats and limits

- Covered: stolen server or backup, curious operator, network attacker, another user, stolen device (section 7), damaged uploads.
- Not covered: malware on the computer, the local library (unencrypted, as today), metadata.
- Not covered: **a dishonest server**. It cannot read or invent anything, but it can hide changes, and it can show an older version of a page, which is encrypted correctly. A device cannot tell that from a user who restored it. The local daily copies are the protection. Clients could sign a chain of all revisions later.
- Every query is keyed by the account of the session. Ids from a client never prove ownership. One test per endpoint tries another user's data and must get 404.
- The server checks size and hash while streaming to disk. Pushes, pages and parts have hard limits.
- Abuse: limits per IP and account in memory, quotas, and registration that is `invite` (default), `open` or `closed`. The server cannot scan content, so complaints are handled per account.
- **The admin page** is at `/admin` of the server, so that an administrator needs only a browser. It is there only while it has a password: 256 random bits, made by a command, of which the server keeps the hash. The password is in a header of every request, which no other page can make a browser send, and wrong ones are limited by address. The page loads nothing from elsewhere, and text from the server never becomes HTML in it. It can do what the commands can do, and nothing more. In 0.5.0 it had an address of its own instead, which needed a tunnel and two settings.

## 7. Accounts

- User name, password, recovery code. **No email anywhere in version 1**: with this encryption an email could not restore notes anyway. So self-hosting needs no mail server.
- The administrator creates invitations with a command.
- Each device has a random 256-bit token. The server stores only its hash. Users see and revoke devices. Unused tokens end after 180 days.
- On the computer, token and account key are in a file for this user only, beside the library but outside `freeink.db` and its copies. The macOS keychain can follow when the app has a stable signature; with today's ad-hoc signature I expect it to ask again after updates (not tested).
- **A stolen device cannot lock the owner out.** A new password, a new recovery code, deleting the account and deleting notes for good all need the password or the recovery code, not only a session. That must include the password: a thief who could set a new one would have what a new recovery code needs. The cost: whoever lost both, but still has a device, makes a new account and sends the notes there.
- **Guessing is slow.** For one user, signing in allows 30 tries and then 1,700 a day from everywhere, of which one address gets 10 and then 260. A device that is signed in gets as many as one address to prove the password. The app asks for at least 10 letters. The cost: with many addresses, a stranger can keep somebody from signing in on a new device for a while. Devices that are signed in do not notice.
- Setting a new password offers to end all other sessions.
- Passkeys, two-factor and sign-in with other companies come later, if needed.
- Deleting an account asks for the password, ends all sessions at once, and removes rows and objects within 24 h. Backups expire within 35 days. Local notes stay.

## 8. History, recovery and backup

- Default retention: every revision for 1 h, the last of every 5 minutes for 24 h, the last of each hour for 7 days, the last of each day for 90 days, and always the newest.
- **Versions of a Word file have less if more than 1 MB is only in that one version:** the same for 24 h, then the last of each day for 14 days. Section 12 says why. When such a note is deleted, its last version stays for 30 days like all others.
- **What was there when something happened stays** for the 90 days: when a page or the note was deleted, or when two devices were in conflict. That is the newest revision of every part at that moment, and the version that lost.
- The first hour is for slow devices, too: they may still fetch what they heard of. Notes that were written lately are thinned out every 10 minutes, all others once a day. Their objects go at the same time. An hour of steady writing, sent every 5 s, takes about 90 MB at first and 2 MB an hour later.
- They count from when a revision was **replaced**, not from when it was made. Otherwise a page that was fine for a year and is damaged today would lose its good version tomorrow.
- Deleted notes can be restored for 30 days. All periods are configurable.
- **Deleting for good** (`POST /v1/notes/forget`) does at once what would happen later: a deleted note loses all content, and any other note its old versions. The space is free with the answer. Backups still have the content until they expire.
- **Bringing a version back makes a new note** with the title and the time of that version. It lies in the folder where the note lies today, because people want back what they wrote and not its old place. The present note and its history stay as they are, on every device, so nothing has to be undone. A deleted note comes back in the same way, as it was at last.
- A version is everything that one push left behind. The server thins out each page for itself, so an old version may lack the exact revision of a page. Then the page is the one before it, or else the one after. Pages that are gone altogether are counted, and the user is told.
- What lost a conflict is a version, too. It says on which device it was, and that the note does not have it.
- Looking at the history needs one request for each page, and the list of deleted notes one for each note that was ever deleted.
- The client groups revisions by part. When one push has both a merged page and a conflict copy, selecting the copy shows the original local page. The same applies to the manifest.
- An object goes with the last revision that needs it. One that no revision ever needed goes after 7 days, so uploads in progress are safe.

Backups do not depend on sync:
- The daily local copies stay as they are.
- `freeink-cloud backup` writes a consistent database copy, then copies new objects to a second place with other credentials. Deletions there wait 35 days.
- A backup leaves out what the server itself drops within the hour: of a page that somebody writes on, it takes one version of every 5 minutes. With all of them, an hour of steady writing would put 720 objects there instead of 12, for 35 days.
- A server knows its own backups. A new one that finds those of another server in its place writes nothing, and `/health/backup` says so. Otherwise an empty copy would be the newest one, and the good ones would go after some weeks.
- If an object comes back and is deleted again, its last deletion starts the wait for removing it from backups. Objects stay at least as long as the two days of complete snapshots.
- One damaged object does not stop a backup. It counts as not complete, says so in the log and at `/health/backup`, and gets the object as soon as it is there again.
- Targets for the official service: lose at most 1 h of server data, be back within 2 h.
- After a restore, the era differs, and clients send again what the server lacks. So a server must be set back with `restore`, or with `repair` if there is only an old copy of its disk.
- The server reads each of its objects once a week and mends it from the backup. In S3, the company does that.
- Once a day it compares the names of the objects in the backup with its own, some requests for each account. What somebody deleted there goes into the next backup again. The content there is read by `check` with a place only: over a network that costs as much as a restore.
- `check` with a place and `restore` have eight objects on their way at once. Measured with 400 objects over a line of 44 ms, that of our own server to its backup: 46 s one after the other, 6 s now.
- A known limit: a restored server and the one that it came from have the same identity, so both can write into one backup, and the newest copy may be of either. The guide says never to run both.

## 9. Technology

- **Rust, one binary, modular monolith, Docker Compose**: agreed. HTTP with axum. Caddy for TLS as an optional Compose profile.
- **SQLite instead of PostgreSQL**: my one challenge.
  - The database holds only metadata, about 200 bytes per revision.
  - Measured on this Mac with 10,000 accounts and 3 million revisions: 256 pushes/s with full disk flush, changes query under 0.1 ms, a 532 MB backup copy in 1.2 s. 10,000 users at 30 pushes a day need about 4 per second.
  - Self-hosting becomes one program and one folder, without database upgrades. Offline clients do not notice a restart of a few seconds.
  - Limits: one server process, a local disk (no network share). Moving to PostgreSQL later means converting a small metadata database.
- **Objects**: a folder or S3, in one small module. `object_store` does not flush local files to disk and brings many dependencies, so S3 uses `rusty-s3` to sign requests and `ureq` to send them, which FreeInk uses already.
- No Redis, queue, Kubernetes or microservices.

Three crates here:
- `freeink-sync`: messages, encryption, merge and queue logic. No network, database or threads, so web and mobile can use it. It works on raw JSON, which is how unknown data survives.
- `freeink-library`: `freeink.db` of the desktop app as a library for `freeink-sync` (section 10). It is here because the simulator tests it, and to keep the change in the desktop app small.
- `freeink-cloud`: the server and its commands. Separate modules for HTTP, accounts, sync rules, database and objects.

Sharing with FreeInk:
- The server needs nothing from `freeink-core`, because it cannot read notes. The test that merged pages open in the real app is in the FreeInk repository: a dependency from here would download all of FreeInk for every build.
- `freeink-core` itself is clean enough to reuse (no window or database code). `freeink-io` is not: it brings rendering, PDF and image libraries.
- No crates are extracted or moved in the desktop repository.

## 10. Changes in the desktop app (Stage 2)

1. Give pages permanent ids and keep them through undo, "make room" and PDF import. The optional field `id` exists already, so `.freeink` stays version 2.
2. Derive missing item ids from content instead of at random, and those of cut pieces from their line (`s/1`).
3. A worker thread does network, encryption and hashing. It writes closed notes itself, in short transactions.
4. Changes to the open note are applied on the UI thread, never during a stroke or while a text box is open, and also to the undo steps.
5. **Move rows instead of rewriting them.** Rows are keyed by position, so a page added in front rewrites every row, and the triggers would copy the old text of each. `UPDATE pages SET n = n + 1` moves them, and only pages that changed are written. Records of the triggers are matched by page id, and the oldest one for a page counts.
6. Settings, conflict messages and device list in English and Vietnamese, without the word "sync", as your guide asks.
7. Reuse `ureq` and plain threads. New libraries: encryption only.
8. Linked files, window state and settings stay on the device.
9. The privacy page, README and Store texts say that notes stay on the computer. They must change with that release.

How `freeink-library` follows what the app writes:
- Turning the cloud on adds tables and triggers to `freeink.db`, all with names that begin with `cloud_`. Turning it off removes them. The app writes its notes as before, and so does an older one with the same library.
- A trigger notes the id of each page that is written, and keeps its text from before the first change, also if the page is removed first: that is the common version for merging. Every other page is its own common version, so nothing is stored twice.
- The app and the worker have connections of their own. What the app has in memory is protected by a gate: before a note is written, the worker tells the app what it will write. The app saves the note first, or refuses while somebody writes there. Afterwards it hears whether the note was written.
- A note in which nobody wrote yet, such as the welcome note of a new computer, is not sent until it is changed. Otherwise every computer would add one.
- **Folders** came with FreeInk 1.26, and with `folder` in the manifest. An app that knows none saves a note without the field. That does not take the note out: the field of the common version counts, and `null` says "in none". `catch_up` at the start of an app gives such rows their folders again, and marks those of which the cloud does not know.
- At the first contact every page and item gets an id. That takes one short transaction for each page, so a save of the app never waits long.

History and account (stage 3):
- "Earlier versions" in the menu of a note shows the page that changed in each version, and the others. A Word file has to be brought back to be read.
- A new password and a new recovery code need the password. Signing out all other devices is chosen at first, because most people change a password when somebody else may know it.
- Before the account is deleted, the app gets the newest notes. If that fails, it says that perhaps not all of them are on this computer. Then everything on the server goes, and the notes here and on the other devices stay.
- All notes in one go, as files that need no server: that is "All notes backup" under "Export" in the app, which was there before.

How the app uses it:
- A thread for each look at the server does all of the work and ends. Nothing runs in between.
- The account and its key are in `cloud/account.json` beside the library, because copies of the library go to USB drives and cloud folders.
- A closed note is written at once, and the app then reads its title and size for the list. For the open note the window waits until no stroke, text box or eraser is in use. It takes over only the pages that changed. View and selection stay, and the change goes into all undo steps, so undo takes back only what was done here.
- An open Word file is sent when it is closed, or an hour after its first change that is not sent.
- When the app ends, it sends the last changes for at most 10 seconds, and not at all if the last try failed.
- A new version of FreeInk does not touch the library before its first window was shown, so its updater can still go back.

Traps that the simulator found, each with a test now:
- The app saves with `INSERT OR REPLACE`. SQLite then also replaces in the statements of a trigger, even with `OR IGNORE`. The common version would be the one before the last save.
- A new page that is on its way has no common version yet, even if it is not marked as changed.
- What is undone while it is on its way looks like the common version, and has to be sent again all the same.
- The app saves the open note also when nothing in it is different, at its end for example. That is not a change.
- A save that reads first and then writes fails at once with "database is locked" if the other connection wrote in between, however long it may wait. It has to ask for the right to write first.

Measured with the saving code of the app and a note of 200 pages with 300 lines (472 KB each), on this Mac. One save, median of 5:

| | One page changed | Page added in front | Front page deleted |
|---|---|---|---|
| FreeInk 1.16, cloud off | 6 ms | 489 ms | 446 ms |
| The same, cloud on | 8 ms | 639 ms | 620 ms |
| Rows are moved (point 5), cloud off | 6 ms | 56 ms | 60 ms |
| The same, cloud on | 9 ms | 52 ms | 50 ms |

- Turning on takes 15 ms for this note, the first contact 0.8 s, or 1.8 s if its pages have no ids. The peak is 41 MB of memory for the whole process.

Measured in the app (release build without a window, this Mac, frames of 1420 × 920 points on a display with two pixels a point). Somebody writes all the time while a note of 200 pages with 250 lines each goes to the cloud for the first time, which took 6.5 s:

| | Cloud off | Cloud on |
|---|---|---|
| Frames while it is sent, p99 / slowest | | 1.3 / 1.9 ms |
| All other frames, p50 / p99 | 1.6 / 3.3 ms | 1.6 / 3.3 ms |
| A frame that saves, 3 and 4 of them | 14–17 ms | 19–37 ms |
| The same save alone, median of 60 | 8 ms | 10 ms |
| Every tenth save, when SQLite moves its log into the library | 11–14 ms | 14–25 ms |
| Peak of memory | 309–334 MB | 322–327 MB |
| Processor while it is sent | | about one core |
| Size of the program | 70.9 MB | 72.7 MB |

- With the cloud off, scrolling, opening, saving and backing up take as long as in 1.16.2 (parts `page`, `scroll` and `library` of `bench/native.rs`). Moving the pen takes 0.29 instead of 0.25 ms on a full page. It takes the same without any call of the cloud's code, and released versions differ as much.
- **A save takes longer with the cloud on.** The triggers write, too: which page changed, and its text from before the first change. Saves run between two strokes, a second after the last change or every 10 s, so this can cost one or two frames there and none while the pen is down.
- The first measurement showed a peak 131 MB higher: the open note was read again while undo still held its old pages.
- Not measured: frames and ink delay in a real window, and Windows. The numbers are from 1.16.2, before the speed-ups that came into the app since.

## 11. Protocol, performance, observability

- `/v1` in the path, JSON for metadata, plain bytes for objects. `GET /v1/server` tells versions, limits and registration mode.
- Encrypted parts carry a format number. A client that is too old for one shows "update FreeInk" and never overwrites that part.
- An old protocol version works for at least 12 months after its successor. After that the answer is a clear "update required".
- `docs/PROTOCOL.md` plus test vectors for messages, encryption and merging, so others can write clients. **Version 1 is frozen.** To see whether the document is enough, a client of 100 lines in JavaScript was written from it alone. It fits the vectors, and changed a note on a real server that the Rust client then read.
- Health: `/health/live` and `/health/ready` (database, objects, free space). Metrics on a separate local port.
- Logs: route name, status, duration, bytes, request id. Never names, tokens, hashes, bodies or IP addresses.

Measured with synthetic ink: a page of 300 strokes is 472 KB of JSON and 131 KB compressed. One stroke is about 0.5 KB.
- So a push first waited 30 s after the last save, or 2 min during steady writing. That felt slow on two real computers. Now it is about 1 s if the server can wait for news, and the server thins out earlier instead (section 8). Word files wait until closed, or an hour.
- Sending only changed items would save more, but adds a second path. Decide after measuring real use.

Acceptance targets for the server, measured on this Mac (release build, disk flushed for every push, each push with 130 KB of upload before it):

| | Target | 19 pushes/s | As fast as 16 devices can (66/s) |
|---|---|---|---|
| Push, p95 | 50 ms | 14–28 ms | 100 ms |
| Changes, p95 | 20 ms | 7 ms | 73 ms |

- 10,000 users with 30 pushes a day need 4 per second. That it runs on 2 cores of a rented server is not measured yet.
- Everybody writes at once, a page of 130 KB every 5 s, while a second device of each waits for it and fetches it. The database has 2,000 versions of each. The time of the news is from the start of the push until the other device hears of it:

| Users | Pushes per second | Processor | Memory | Upload, p95 | Push, p95 | News, p95 |
|---|---|---|---|---|---|---|
| 10 | 2 | 1 % of a core | 12 MB | 26 ms | 15 ms | 15 ms |
| 50 | 10 | 5 % | 19 MB | 25 ms | 7 ms | 9 ms |
| 200 | 38 | 19 % | 46 MB | 59 ms | 22 ms | 25 ms |
- 200 uploads of 8 MB at once take 175 MB of memory. The target is 256 MB.

Acceptance targets for the app. Section 10 has the numbers. All are met but for the frames that save, and the ink delay in a real window is not measured:
- Cloud off: no difference in `bench/run.mjs`. Cloud on: frame times and ink delay within its normal variation.
- At most 40 MB more memory and one core while uploading, one request per 25 s when idle, which waits at the server (the simulator checks that a look without changes is one request).

Web and phones: there is no phone app. A [web version](https://github.com/freeink-app/freeink-web) is on trial, with a repository and releases of its own. The only thing here for it is that Caddy serves the folder `web` at `/app/` and sends share links there, if there is something in it: the image and the server know nothing of it, so neither has to wait for a release of the other. Browsers may keep the files of a release (3.5 MB), because their folder has the name of its hash, but never `index.html` or an error. `tests/web.sh` checks that in CI. What was checked, so that the protocol does not stand in their way:
- **`freeink-sync` builds for the web, iOS and Android as it is.** CI builds all three. In Chrome, a test signs in, gets a note, changes it and sends it.
- **A Web Worker is enough**, so `Http` and `Library` stay as they are, without `async`. In a worker, a request may wait for its answer. The files of a browser (OPFS) can be read and written there without waiting, too, which a library would need; the test keeps its notes in memory. While the worker signed in, the page never stood still for more than 6 ms. The page itself can wait for news and wake the worker.
- **No CORS headers, and no setting for them.** A web app comes from the same address as the server, behind the same proxy, and a phone app does not need them. If somebody ever wants pages from elsewhere, the proxy can add the headers without a change here.
- **The key of a password** needs 64 MiB for as long as it is computed. That takes 0.06 s on this Mac, 0.3 s on its slow cores in the background, and 0.1 s in Chrome with everything else of signing in. A cheap phone has about a tenth to a twentieth of the speed, so 1 to 3 s, once for each time somebody signs in. That is estimated and not measured: no such phone was at hand. Less memory would make guessing cheaper for everybody, so it stays.
- **Memory**: large files go to the disk in pieces of at most 8 MiB, but a note that is fetched is in memory with all its new pages, as text. 120 pages with 300 lines each, 51 MB of text, took 114 MB. When the pages were parsed, they took 2 GB. The program for the browser has 1.4 MB, and took 65 MB while it ran, nearly all for the password.
- **One note only**, or only the titles, can be fetched with the protocol as it is. The ready-made `Client` always fetches everything. A phone app would need a library that knows of pages that are not on the device; `Library` has no word for that yet.
- **Sleep**: every request can be cut and sent again, so nothing special is needed. The server cannot wake a phone. That would go through Apple or Google.

Local client measurements on an Apple silicon Mac, release build, median of seven runs against `745da60`. Setup and network time are excluded.

| Work | Before | After |
|---|---:|---:|
| Ask for the common version of each of 2,000 newly marked pages, using the existing index on note and part | 263 ms | 11.9 ms |
| Build and list the history of 100 pages with 100 edits each and one unchanged manifest, grouping revisions by part | 61.5 ms | 1.21 ms |

## 12. Operations, cost, license

Assumptions: 200 MB per user with history, 30 page versions a day, two devices. Server on Hetzner, objects on Cloudflare R2, second copy on Backblaze B2. Without tax and your time.
- 100 users: 20 GB, about €7–10 a month.
- 1,000 users: 200 GB, about €15–25.
- 10,000 users: 2 TB and 9 million uploads a month, about €100–130.
- **Word notes are the exception.** Their text is one compressed part of the `.docx`, which is new after every change. FreeInk 1.17 and 1.18 also sent all pictures again. A file of 10 MB that was saved every 10 minutes filled 2 GB in about 200 saves, or four working days.
- So the app sends a Word file when it is closed, and at most once an hour while it is open. Of a file of more than 1 MB it sends only the pieces that are new. 200 versions of that file now need about 17 MB, if its size comes from pictures.
- And of versions that need more than 1 MB for themselves, only 14 daily ones stay after the first day: those that older apps sent, and files with a very long text. With 10 versions a day, a file of 10 MB then needs about 0.25 GB.
- If all 10,000 filled a 2 GB quota, it would be about €450. The quota decides the cost.
- Prices: [R2](https://developers.cloudflare.com/r2/pricing/index.md) and [B2](https://www.backblaze.com/cloud-storage/pricing) from their own pages. For [Hetzner](https://costgoat.com/pricing/hetzner), sources disagree after two increases in 2026, so check before ordering.

How others save a document (read in December 2026, on the pages of the makers or in their source code):

| | A small change | The whole file | A version to go back to |
|---|---|---|---|
| Google Docs | [added to a list of changes](https://drive.googleblog.com/2010/09/whats-different-about-new-google-docs_22.html), sent at once (described in 2010) | How often it writes a `.docx` is [not published](https://support.google.com/drive/answer/9276408?hl=en) | Merged later. Other files: [30 days or 100 versions](https://support.google.com/drive/answer/2409045?hl=en) |
| Word, file in OneDrive | [every few seconds](https://support.microsoft.com/en-us/office/collab-files/what-is-autosave), and [not the whole file](https://techcommunity.microsoft.com/discussions/onedriveforbusiness/learn-how-onedrive-sync-works-with-office-2016/41435) (described in 2017) | | about every 10 min |
| Word, file on the computer | | A recovery copy [every 10 min](https://support.microsoft.com/office/recover-files-in-office-for-mac-6c6425b1-6559-4bbf-8f80-4f038402ff02) (page for the Mac). The file itself only when the user saves | |
| LibreOffice | | A recovery copy [every 10 min](https://raw.githubusercontent.com/LibreOffice/core/master/officecfg/registry/schema/org/openoffice/Office/Recovery.xcs), once nobody typed for 10 s | |
| ONLYOFFICE | [after 1 to 2 s](https://raw.githubusercontent.com/ONLYOFFICE/sdkjs/master/common/apiBase.js) | [5 s after the last person closed it](https://api.onlyoffice.com/docs/docs-api/get-started/how-it-works/saving-file/) | |
| Collabora | | [30 s after the last change, at most 5 min](https://sdk.collaboraonline.com/docs/installation/Configuration.html). Every 30 s since it saves in the background | |
| Figma | [every 0.5 s](https://www.figma.com/blog/making-multiplayer-more-reliable/) | every 30 to 60 s, on the server | |
| Xournal++ | | A copy [every 3 min](https://raw.githubusercontent.com/xournalpp/xournalpp/master/src/core/control/settings/Settings.cpp). Large files [freeze it](https://github.com/xournalpp/xournalpp/issues/2675) | |
| FreeInk 1.18 | | 5 s after the last change, at most 60 s. The user's own file only with Ctrl + S | Cloud: when it is closed, or after an hour |

- All of them save something without being asked. They keep three things apart: work that must survive a crash, the file itself, and versions. FreeInk does, too.
- What differs is the price of a save. FreeInk writes the whole file, on the thread that draws the window.

Measured with FreeInk 1.18.0 on this Mac (release build, made-up files, pictures of noise, median of 9):

| | One save stops the window for | New in the file after one more change |
|---|---|---|
| 5 pages of text, 9 KB | 8 ms | 8 KB |
| 91 pages of text, 0.13 MB | 76 ms | 132 KB |
| 31 pages with 20 pictures, 10 MB | 105 ms | 36 KB (0.4 %) |
| 61 pages with 40 pictures, 30 MB | 271 ms | 70 KB (0.2 %) |

What followed:
1. **The app waits longer when a save is slow.** If the last one took more than 50 ms: 30 s after the last change, at most 5 min. Closing, another note, another window and a crash of the app itself save at once as before, so only a power cut or a killed program can cost these minutes.
2. **Only the new pieces of a large `.docx` are sent**, and fetched. A `.docx` is a ZIP, and pictures stay the same bytes in it. Microsoft [cuts these files at the same places](https://learn.microsoft.com/en-us/openspecs/sharepoint_protocols/ms-fsshttpd/1cb2efd5-db6f-40fe-aae6-6957666c4e42). In the files above, 37 of 10,141 KB and 73 of 30,116 KB were new.
   - FreeInk 1.17 and 1.18 cannot read these notes. They say that a newer FreeInk is needed and leave them alone. Smaller Word files and all other notes are as before.
   - The server sees which pieces stay the same, and their sizes. It cannot tell what they are.
   - The first upload and the first download need one request for each picture of 32 KB or more, and 1000 at the most.
   - Not checked: whether Word itself leaves the pictures as they are when it saves. If not, the file is sent as a whole that one time.

**Later, if it is needed: a journal of small changes in the app**, as Google Docs and Figma have. A letter is 20 bytes, a pen line 445. 200 edits of text, replayed over the first file, gave the same file in all six tests. But ink is only partly in that journal, an older FreeInk would ignore it, and a file that is read again may get other ids. Only if losing minutes in a power cut turns out to be a problem.

Upgrades:
- Every version is an image at `ghcr.io/freeink-app/freeink-cloud`, for `amd64` and `arm64`. CI starts it, backs it up and restores it before it is published. Building takes a process of 570 MB, too much for the small server below.
- The server copies its database before each migration. Rollback is the old image plus that copy, and clients send again what is missing.
- Self-hosting needs 1 core, 512 MB, a local disk and a domain with TLS. Plain HTTP is allowed only on the same computer.

License (FreeInk is MIT, and you are its only human committer):
- **MIT**: simplest, code moves freely both ways. Anyone may run a closed version.
- **Apache-2.0**: like MIT with a patent grant. Slightly more paperwork.
- **AGPL-3.0**: whoever offers a changed server must publish its source. Its code cannot go into the MIT app, and changing it later needs every contributor.
- MIT code can be used in an AGPL server, so an MIT `freeink-sync` fits both sides.

## 13. Decisions for you

1. **End-to-end encryption for everyone, no optional mode.** Recommended. Cost: nobody, including you, can rescue a user who lost password, recovery code and all devices.
2. **SQLite instead of PostgreSQL.** Recommended. Cost: one server process. Choose PostgreSQL if you expect several servers soon. The rest of this design stays the same.
3. **Page revisions with client merge, no CRDT.** Recommended. Cost: live collaboration needs more protocol later.
4. **AGPL-3.0 for the server, MIT for `freeink-sync`.** Recommended. Cost: server code cannot move into the app. All MIT is the easy alternative.
5. **User name and recovery code, no email, registration by invitation.** Recommended. Cost: no way to contact users about incidents, so a public launch probably adds an optional email.
6. **Permanent page ids and content-based item ids in FreeInk (Stage 2).** Needed for safe sync. It writes an existing optional field. Older versions still open these notes.
7. **Retention 24 h / 7 days / 90 days, 30 days for deleted notes, 2 GB quota on the official service.** A starting point, all configurable. Also changed on 2026-12-27: within the 24 h, every version stays for 1 h only, then one of every 5 minutes. Changed on 2026-12-27: 24 h and 14 days for versions of Word files that need more than 1 MB for themselves.

## 14. Known limits

Each is known, and can wait for the reason behind it.

Server:
- **One process and one connection to the database.** Measured with 200 users who write at the same moment: a fifth of a core. Add connections for reading when `changes` takes more than 20 ms.
- **It must be behind a proxy.** It has a limit for slow bodies, but not for a client that sends the header of a request very slowly. Caddy has one.
- **A backup needs up to three times the size of the database** for a moment, on the disk of the data. The database has about 200 bytes for a revision, and a tenth of the disk stays free.
- **What a user uploads and has not pushed yet** counts only once each object is complete, so 40 uploads at once may go over the quota by 320 MB. 512 MB always stay free.
- **An object is looked at once a week**, or once in two weeks if the daily job moves over midnight.
- **After a restore, a device that had not looked for changes for a while** has no common version with the server any more. Then nothing is lost, but what was deleted meanwhile can come back.
- **Two servers with the same data**, such as an old one that was started again after a move, cannot be noticed. The guide says so.

Clients:
- **The history of a note needs a request for each page**, and the list of deleted notes one for each note that was ever deleted. 1000 pages take a minute. The server can list them at once when somebody has to wait for it.
- **A note is fetched as a whole.** 51 MB of text took 114 MB of memory. A phone that shows one page of a large note would need more in `Library`.
- **A field that the program learns of with an update** can be overwritten once, see section 4.

Not checked, because it was not at hand: the guide on a rented computer, R2 or B2 (S3 is tested with versitygw), a cheap phone, and whether Word itself leaves the pictures of a file as they are. Nobody has checked the law for a public server.

## 15. What changed since the approval

The sections above are up to date. These are the places where they differ from what was approved:

- Section 4: a push says what the client has seen of the account (`seen`), instead of naming a parent for each part. Clients merge a note as a whole anyway. The era is new.
- Section 5: keys are derived instead of random. Sharing therefore starts with a new random key.
- Section 3: the ids of old pages come from their content, not their position. Pieces of a cut line are one item.
- Section 7: a session alone cannot change the password or the recovery code any more.
- Section 8: retention counts from when a revision was replaced. Notes can be deleted for good at once.
- Section 9: `rusty-s3` and `ureq` instead of `object_store`.
- Section 10: rows are moved, not rewritten.
- Section 11: no IP addresses in the log at all.
- Section 10: the part for `freeink.db` is a crate here, `freeink-library`, and not code in the desktop app.
- Section 4: a push that is sent again gets the answer of the first one, also if some of its revisions have left the history since. Before, that was an error, and a note that somebody had deleted meanwhile came back.
- Section 4: without a common version, a Word file counts more than none. And when a restored server lacks a file that is gone here, too, the old version goes to the history without it. Before, that note was never sent again.
- Section 8: an old version comes back as a new note, not as a new revision of the same note. Nobody has to know which of two changes counts, and the present version cannot get lost.
- Section 4: a note keeps its pages when two devices together deleted all of them. Before, such a note had none, and FreeInk 1.17.0 ends when it is open.
- Section 8: versions of Word files that need much space have a shorter history (decision 7).
- Section 3: large Word files are cut where their pictures are, and versions share the pieces. The first format sent them as a whole.
- Section 4: clients wait for news at the server. The plan was to ask every minute.
- Section 8: versions get fewer after an hour already, because there are more of them now. What was there at a deletion or a conflict is not thinned out.
- Section 12: images are published. The plan had only a `Dockerfile` that everybody builds.
- Section 14 had the next steps of 2026-12-26. They are done, and it lists the known limits now.
- Section 8: a backup takes fewer versions than the server has, and a server never writes over the backup of another one.
- Section 6: there is an admin page. The plan had only commands.
- Section 5: a link has a derived key and a copy, instead of a random key for the note itself (section 16).

## 16. Links to a copy

Approved on 2026-12-29. A user gives a note to somebody who has no account. It opens in the app as a new note of that person.

What must stay true:
- The server cannot read a shared note. The key is behind the `#` of the link.
- A link opens its copy and nothing else: no other note, nothing written later, no earlier version, no folder, no name of the owner.
- Ending works at once, also behind a proxy: every answer says `no-store`.
- What was ended does not come back, neither with a request that was late nor with a backup.
- What a link needs stays as long as it lives, and not longer. It never touches a note or its history.

Why it is built this way:
- **A copy, not the note.** With the key of the note, a link would open all versions for ever. The copy costs the space of the pages once more. The files are not copied, because each has a key of its own in the pages.
- **The link key is derived from the account key and the link id.** So every device can show the address of every link, and nothing has to be synced or stored for that.
- **Sending again costs only what changed.** The revision of a part comes from the link key and its content, so the same page gives the same object. Whoever has the link and looks twice can see which pages changed.
- **Every link ends**, after 7, 30 or 90 days. A forgotten link would otherwise stay open for ever.
- **An ended link leaves its id behind**, the last 1000 of an account. This is what stops a request that was on its way. They need 100 bytes each.
- **No links in backups that are restored.** `restore` and `repair` delete them all, because somebody may have ended one since. The owner can make new ones. `repair` could keep them if only an object is lost, but it cannot tell that from an old copy of the disk.
- **Links have limits of their own**, by address and by link, and 5 GiB a day for the links of one account. A stranger who downloads never takes a turn or a request of the owner. The 5 GiB are counted in memory, so a restart begins a new day.
- **The page at `/s`** tells people without FreeInk what to do. If there is a web version, Caddy sends `/s` to `/app/` instead: the browser keeps what is behind the `#`, so the note opens there and the key is in no request. The app makes the same links either way. It is the only thing that a browser needs from here, asks the server for nothing, and may not by its policy. It does not know whether the link still works, because asking would tell the server who is there before FreeInk does. Whoever controls the server can change this page to read the key. That is the weakness of every page in a browser (section 5). Pasting the link into the app does not load the page.
- **`FREEINK_LINKS=off`** answers like a server that has never heard of links. Turning it on again brings back those whose time is not over.

Measured on this Mac, client and server in one release build, with a note of 200 pages with 300 strokes each (273 KB of JSON a page) and one with a PDF of 50 MB that is on the server already:

| | 200 pages | PDF of 50 MB |
|---|---|---|
| Share | 2.3 s, 216 requests | under 0.01 s, 4 requests |
| The same with 50 ms for each request | 15 s | 0.2 s |
| Share again without a change | 2.2 s, 15 requests | under 0.01 s, 2 requests |
| Open | 0.4 s, 202 requests | 0.07 s, 10 requests |
| The same with 50 ms for each request | 13 s | 0.7 s |

Eight downloads at once, without a pause, got 5 GB in 4 s and nothing after that. Another account wrote 150 times meanwhile: 95 % of its pushes took less than 1.7 ms, as without the downloads (2.5 ms). A real line is slower than that and can be full, which this does not show.

Known limits:
- Two devices that send another copy to the same link at the same time: the one that arrives last counts.
- Who opens the link while another copy arrives begins again, once.
- A note that never reached the server has no deletion there, so the app has to end its links.
- The server cannot tell what is shared. An administrator who gets a complaint ends the link by its id, without its key.
