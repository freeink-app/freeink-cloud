# The FreeInk Cloud protocol, version 1

For everybody who writes a client or a server. [DESIGN.md](DESIGN.md) says why it is this way. The types are in `crates/freeink-sync/src/wire.rs`, and `crates/freeink-sync/tests/vectors.json` has examples to test your code with. Rust programs can use the crate `freeink-sync` (MIT), which does everything in this document but the network and the local library.

The server stores encrypted objects and puts changes in an order. It cannot read notes, and it never merges. That is the work of the clients.

## Words

- **Account key**: 32 random bytes that only the devices of a user have.
- **Note**: a UUID.
- **Part**: a page of a note, or its **manifest**: title and page order. A page has a UUID that never changes. The manifest is the part `00000000-0000-0000-0000-000000000000`.
- **Revision**: one version of a part. The client makes a random UUID for each.
- **Object**: 1 byte to 8 MiB (8,388,608 bytes) of encrypted bytes, named by its SHA-256 in lower-case hex.
- **Sequence number** (`seq`): counts the pushes of an account. It only grows. Never use the clock of a device for order.
- **Era**: a random UUID of the server. It is another one after the server came back from a backup.

## Requests

Bodies and answers are JSON, objects are plain bytes. UUIDs are lower case with dashes. Times are seconds since 1970, by the clock of the server. Ignore fields that you do not know. Send `Authorization: Bearer <token>` with every request that needs a session.

| Request | Session | Body → answer |
|---|---|---|
| `GET /v1/server` | no | → `{version, protocol: [oldest, newest], registration: "open"/"invite"/"closed", max_object, max_wait}` |
| `POST /v1/accounts` | no | `{user, invite?, kdf, password: Lock, recovery: Lock, device}` → `{token, key}` |
| `POST /v1/kdf` | no | `{user}` → `Kdf`. A user that does not exist gets an answer, too. |
| `POST /v1/sessions` | no | `{user, proof: Proof, device}` → `{token, key}` |
| `DELETE /v1/sessions/{id}` | yes | → `null` |
| `GET /v1/account` | yes | → `{user, bytes, quota, sessions: [{id, device, created, used, current}]}` |
| `PUT /v1/account/locks` | yes | `{proof, password?: [Kdf, Lock], recovery?: Lock, end_other_sessions?}` → `null` |
| `DELETE /v1/account` | yes | `{proof}` → `null` |
| `GET /v1/changes?after=N&wait=S` | yes | → `{parts: [Revision], seq, era, digest, more}`. `wait` is optional, see "Waiting for news". |
| `POST /v1/push` | yes | `{note, era, seen, parts: [{part, rev, body, files, copy}]}` → `{seq}` |
| `GET /v1/notes/{note}` | yes | → `[Revision]`, the newest one of each part |
| `GET /v1/notes/{note}/{part}` | yes | → `[Revision]`, up to 1000 that are left, newest first |
| `POST /v1/notes/forget` | yes | `{proof, notes: [note]}` → `null` |
| `POST /v1/revisions/unknown` | yes | `[rev]` → those that the server does not have |
| `POST /v1/objects/missing` | yes | `[hash]` → those that the server does not have |
| `PUT /v1/objects/{hash}` | yes | the bytes → status 204 |
| `GET /v1/objects/{hash}` | yes | → the bytes |

- `Kdf` is `{salt, memory_kib, passes}`, `Lock` is `{auth, key}`, and `Proof` is `{"password": auth}` or `{"recovery": auth}`. See "Keys".
- `Revision` is `{note, part, rev, seq, at, device, body, copy}`. `body` lists the objects of its content. **An empty `body` means that the part is deleted.**
- A push has at most 1000 parts and 20,000 objects, a list in another request at most 20,000 entries (`forget`: 1000 notes), and a message at most 4 MiB.

### Problems

Every other status than 2xx comes with `{error, message, objects?}`. `message` is in English and can be shown. If there is no such body, a proxy answered: treat it as no connection.

| `error` | Status | What to do |
|---|---|---|
| `conflict` | 409 | The note has changes that you do not know. Get them, merge, push again. |
| `ahead` | 409 | The server was restored from a backup. Compare everything, see below. |
| `missing_objects` | 422 | Upload `objects`, then send the same push again. |
| `quota_exceeded` | 507 | The account is full. Keep the change, tell the user, go on with other notes. |
| `sign_in` | 401 | The session has ended, or name or password are wrong. |
| `wrong_proof` | 403 | The session is good, but the password or recovery code in `proof` is not. |
| `not_found` | 404 | Not there, or it belongs to somebody else. The server does not say which. |
| `taken` | 409 | Another account has this name. |
| `invalid`, `too_large` | 400, 413 | A mistake in the client. The same request will fail again. |
| `too_many_requests` | 429 | Wait some minutes. |
| `update_required` | 426 | This server does not speak your version any more. |
| `internal` | 500 | Try again later. |

After a lost connection you do not know whether a request was done. Every request can be sent again: a push with the same `rev`s gets the same answer, and an object that is there already is accepted.

## Keys

All keys have 32 bytes. Keys, salts and tokens are written in URL-safe base64 without padding.

```
derive(key, label, data) = HMAC-SHA256(key, label ‖ 0x00 ‖ data)

note key    = derive(account key, "freeink note 1", note id as 16 bytes)
file key    = derive(account key, "freeink file 1", SHA-256 of the whole file)
```

**Seal** (`place` says where the content belongs):

```
nonce       = first 24 bytes of derive(key, "freeink nonce 1", place ‖ SHA-256(content))
object      = 0x01 ‖ nonce ‖ XChaCha20-Poly1305(key, nonce, content, additional data = place)
```

The first byte is the algorithm. If you do not know it, the user needs a newer program. The same content for the same place gives the same object, so an interrupted upload can go on. One object holds at most 8,388,567 bytes of content.

**Password.** Normalize it to NFKC, then `password key = Argon2id(password, salt, memory_kib, passes, 1 lane, 32 bytes, version 0x13)`. Clients use 65,536 KiB, 3 passes and 16 random bytes of salt. Refuse a `Kdf` with less, because that server may want to guess the password, and one with more than 1 GiB or 20 passes.

**Recovery code.** 32 random letters of `0123456789ABCDEFGHJKMNPQRSTVWXYZ`, shown in groups of four. To read one, make letters large, read `O` as `0`, `I` and `L` as `1`, and ignore everything that is no letter or digit. `recovery key = derive(SHA-256(the 32 letters), "freeink recovery 1", "")`.

**Lock**, for either of the two keys:

```
auth        = derive(that key, "freeink sign in 1", "")
key         = seal(derive(that key, "freeink lock 1", ""), place "account key", account key)
```

The server gets only `auth` and `key`. It cannot get from one to the other. Signing in returns the `key` of the lock that was proved.

A session alone cannot change a lock, delete the account or forget notes. The device may be stolen. Ask the user for the password or the recovery code, and offer `end_other_sessions` with a new password.

## Content of a part

The content is this JSON, compressed as raw deflate and cut into pieces of 8,388,567 bytes:

```json
{"format": 1, "modified": 1800000000000, "files": {"<file id>": {"key": "…", "size": 123, "objects": ["…"]}}, "doc": {}}
```

- Piece `n` of `count` is sealed with the note key at the place `"part" ‖ note ‖ part ‖ rev ‖ n ‖ count`: ids as 16 bytes, numbers as 4 bytes, highest first. So the server cannot give one page for another, or drop a piece.
- `modified` is the clock of the device in milliseconds. Only show it.
- `format` grows when an older client would misread a part, not for a new field or kind of item. If it is larger than what you know, leave the note as it is, send nothing for it, and ask the user to update.
- Compressed bytes may differ between programs. Do not compare objects to find out whether two pages are the same.

**Files** are the PDF, the Word file and the large pictures that a part shows. Piece `n` of `count` (8,388,567 bytes each, the last one shorter) is sealed with the file key at the place `"file" ‖ n ‖ count`. List all objects of its files in `files` of a pushed part, also if the server has them already. It deletes objects that no revision needs.

**Large Word files** (more than 1 MiB) have pieces that the next version can share. Such a file has no `key`, but `parts`, one for each object, in order:

```json
{"size": 123, "objects": ["…", "…"], "parts": [{"key": "…", "size": 100}, {"key": "…", "size": 23}]}
```

- A piece is sealed as if it were a whole file: with a key made of its own content, and at the place `"file" ‖ 0 ‖ 1`. So a piece with the same content is the same object. It has 1 to 8,388,567 bytes, and all sizes together are `size`.
- Cut where the entries of the ZIP begin and end, but leave entries of less than 32 KiB together with their neighbors. Any other cut can be read, too.
- A part with such a file has `format` 2, all others have 1. FreeInk 1.17 and 1.18 know only 1.
- Before you fetch a piece, look whether the version that is here has it.

**Manifest**: `{"title", "created", "word": "<file id>" or null, "pages": ["<page id>", …]}`.

**Page**: the page as in a `.freeink` file, but without `id`, which is the part. A PDF page has `pdf.file`, the id of the file. A picture (`src` of an item, `data:<type>;base64,<data>`) of 32 KiB or more becomes a file with the id `picture-<SHA-256 of its bytes>`, and `src` becomes `data:<type>;base64,@picture-<…>`.

### Keep what you do not know

Newer programs add fields and kinds of items. A client that saves a page must write back every field that it did not know, and every item that it could not show, at its old place. Never take an unknown item for a deleted one. Also remember what your program did understand, so that a later version of it can tell "not known then" from "removed by the user".

### Ids

Merging needs ids that never change.

- **Items** have an `id` that is unique in their page. One that has none, or that of an earlier item, gets `c-` and the first 12 bytes of its content hash in hex. If that is taken, too, `-2`, `-3` and so on follow.
- **Pieces of a line.** When an eraser cuts an item, the first piece keeps its `id`, for example `s`. The others get `s/1`, `s/2` and so on, with a number that no piece of `s` has on this page, also if the item that is cut is `s/1` itself. Do not use `/` in other ids.
- **Pages** of a note that was never sent and has no page ids: `derive(account key, "freeink page 1", content hash of the page ‖ number)`. The hash is that of the page without the ids of its items. The number, 8 bytes with the highest first, counts the pages with the same content before it. Take the first 16 bytes, and set the version to 8 and the variant bits as RFC 9562 says. New pages get a random UUID.

The **content hash** is a SHA-256 of the item or page without its own `id`:

| Value | Bytes |
|---|---|
| `null`, `true`, `false` | `0`, `t`, `f` |
| number | `n` ‖ IEEE 754 double, highest byte first, −0 as 0 |
| string | `s` ‖ length in bytes ‖ UTF-8 |
| array | `[` ‖ count ‖ the values |
| object | `{` ‖ count ‖ for each field, sorted by the bytes of its name: length of the name ‖ name ‖ value |

Lengths and counts have 8 bytes, highest first. `1` and `1.0` are the same number, here and whenever values are compared.

## Bringing both sides together

A client remembers, in the same transaction as the change to the notes themselves:

- its **position**: `seq`, `era` and `digest` (all zero at the beginning),
- for each part the last revision that it has or had: `rev`, `seq` and whether it was deleted,
- the content of each part when both sides last had the same, the **common version**,
- a push whose answer has not come yet, with its `rev`s and contents.

The **digest** is the XOR of the `rev`s of all newest revisions of the account, those of deleted parts included.

### Pull

1. `GET /v1/changes?after=<seq>`. It has the newest revision of every part that changed since, and no older ones. While `more` is true, ask again with the `seq` of the answer. A push is never cut in two.
2. Work out the digest that you would have after these changes. If it is not that of the answer, if `era` is another one (and your `seq` is not 0), or if the answer is `ahead`: **compare everything**.
3. Otherwise take the changes, note by note. Skip revisions that you sent yourself. Merge a part that also changed here.
4. Save the new position last.

Download everything that a note needs before you change it, and change it in one step.

### Waiting for news

With `wait=S`, the answer to `changes` comes at once if the account has something newer than `after`. Otherwise it comes as soon as something is pushed, or after `S` seconds, with `seq` as it was. The longest time is `max_wait` of `GET /v1/server`. **Without that field, or with 0, the server does not wait** and answers at once.

- Begin with the `seq` of your position. If the answer has a higher one, pull as usual. Your own pushes wake you, too: ask again from your new position.
- The server may answer early without news, for example because it ends or too many requests of the account wait already (20). A proxy may cut the connection. Nothing is lost: ask again from the same position. **But pause before**, 5 seconds at first and up to a minute, whenever an answer came early and your position is still the same.
- If there is no answer 10 seconds after the time is over, the connection is dead.

### Push

1. Pages first, then the manifest, then pages that were deleted. Then a manifest never names a page that is missing.
2. Write down the push with its `rev`s before you send it.
3. Ask `objects/missing`, and upload those. One of the others may go before your push arrives: then the answer is `missing_objects`.
4. `POST /v1/push` with `era` and `seen` from your position. After your own push of the same note, `seen` is the `seq` of that answer.
5. The server takes all parts or none. It answers `conflict` if the note changed after `seen`, and `ahead` if `era` is not its own.
6. If the connection is lost, send exactly the same push again, also after a restart of the program.

A part with `copy: true` goes only to the history. Use it for a version that lost a conflict.

### Deleting

- Delete a page with a revision without `body`, and a note with one for its manifest.
- **These marks stay forever**, even when the content was removed from the server. A device that was away for years learns from them that the note is deleted. Remember them, too.
- A page that another device changed since comes back, and so does the note, as a whole.
- Deleted notes keep their content for 30 days (or what the server is set to). `POST /v1/notes/forget` removes it at once, and from a note that is not deleted all old revisions. The newest revisions and the digest stay as they are. Backups of the server have the content until they expire.

### Comparing everything

After a restore, the server may lack revisions that you have, although it has newer ones of the same part.

1. Get all newest revisions: `changes` from 0.
2. For each part whose revision is not the one you know, ask `revisions/unknown` whether the server still has yours.
3. If it has yours, the other one is simply newer: take it as in a pull.
4. If it does not have yours, your version counts as changed here and must be sent again. If the `seq` of the server's revision is lower than that of yours, the server went back to an older version, which is the common version now. Otherwise there is no common version.
5. Without a common version, nothing is deleted on either side.

Sequence numbers jump ahead with every restore, so a number is never used twice.

### Merging

`base` is the common version, `local` what is here, `remote` what is on the server.

**Fields** of a page or manifest: if only one side changed one, that value counts. If both did, that of the server stays. Without a common version, a `word` file counts more than `null`.

**Items**, by id:
- Only on one side and not in `base`: it stays. Untouched on one side, changed or deleted on the other: so it is.
- Deleted on one side, changed on the other: the changed one stays.
- Only `erasures` differ: the marks of both sides, without those that one side took back.
- Both typed different texts: the server's stays, and the local one becomes a new item, 24 to the right and down.
- One typed, and the other changed something else: both changes.
- Anything else: the server's stays.
- **All pieces of a line are one item.** If both sides changed any of them, all pieces of the server stay, and none of the local ones. Pieces of both sides together would fill what each had erased. If one side deleted all pieces, those of the other stay.

**Order** of items, and of pages: that of the server. What is only here comes behind the thing that it followed here, or to the beginning. If only the local side moved things, it is the other way around.

**Another layout**: if `pdf` differs, for example because room was made between the lines, ink of one side would lie on the wrong words. The page of the server stays, and the local one becomes a new page behind it.

**Pages**: one that one side deleted stays if the other side changed it. If no page would be left, all pages of `base` stay that either side still has, in their old order.

**Word files** cannot be merged. If both sides changed it, the local note becomes a second note.

**Without a common version**: items with the same content are the same item, whatever their ids. The rest of both sides stays.

Whenever something local is not in the result, send the local version as a `copy`, and tell the user.

## Showing the history

- A push has one `seq`, so all revisions with the same `seq` belong together: a version. One with `copy` is a version of its own.
- The note at a version: for each part the newest revision without `copy` up to that `seq`. The manifest names the pages.
- Old revisions become fewer, for each part on its own, the first ones after an hour. If one of the newest revisions is gone when you fetch it (`not_found`), it was replaced meanwhile: ask for the changes again. If a page has none that is old enough any more, show the oldest one that is left. Say so if it has none at all.
- To bring a version back, send it as a new note with a new id. Then the present one cannot get lost.
- A deleted note is one whose newest manifest has no `body`. Its history has the last content until it is removed.

## Versions

- The path has the version. A server speaks an old version for at least 12 months after the next one appears. After that it answers `update_required`.
- New fields may appear in every message without a new version. New kinds of items and new fields in pages are no matter of the protocol: see "Keep what you do not know".
