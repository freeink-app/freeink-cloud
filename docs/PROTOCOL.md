# The FreeInk Cloud protocol, version 1

For everybody who writes a client or a server. [DESIGN.md](DESIGN.md) says why it is this way. Rust programs can use the crate `freeink-sync` (MIT), which does everything in this document but the network and the local library. It also runs in browsers, on iOS and on Android.

`crates/freeink-sync/tests/vectors.json` has an example of every message, key, hash and merge below, to test your code with.

**Version 1 is frozen.** What may still be added to it, and what needs a version 2, is under "Versions".

The server stores encrypted objects and puts changes in an order. It cannot read notes, and it never merges. That is the work of the clients.

## Words

- **Account key**: 32 random bytes that only the devices of a user have.
- **Note**: a UUID.
- **Part**: a page of a note, or its **manifest**: title and page order. A page has a UUID that never changes. The manifest is the part `00000000-0000-0000-0000-000000000000`.
- **Revision**: one version of a part. The client makes a random UUID for each.
- **Object**: 1 byte to 8 MiB (8,388,608 bytes) of encrypted bytes, named by its SHA-256 in lower-case hex.
- **Sequence number** (`seq`): counts the pushes of an account. It only grows. Never use the clock of a device for order.
- **Link**: a UUID for a copy of one note that everybody can read who has the address with its key. See "Links".
- **Era**: a random UUID of the server. It is another one after the server came back from a backup.

## Requests

Bodies and answers are JSON, objects are plain bytes. UUIDs are lower case with dashes. Times are seconds since 1970, by the clock of the server. All whole numbers are below 2^53, so JavaScript can read them. Ignore fields that you do not know. A field with `?` may be missing or `null`, and in a body `files`, `copy` and `end_other_sessions` may be missing, too. Send `Authorization: Bearer <token>` with every request that needs a session.

| Request | Session | Body → answer |
|---|---|---|
| `GET /v1/server` | no | → `{version, protocol: [oldest, newest], registration: "open"/"invite"/"closed", max_object, max_wait, links?}` |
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
| `GET /v1/links` | yes | → `[{link, note, at, until}]`, those that have not ended |
| `PUT /v1/links/{link}` | yes | `{note, days, parts: [{part, rev, body, files}]}` → `{until}` |
| `DELETE /v1/links/{link}` | yes | → `null`, also if there is no such link |
| `GET /v1/shared/{link}` | no | → `{parts: [{part, rev, body}], until}` |
| `GET /v1/shared/{link}/{hash}` | no | → the bytes, if this link names the object |

- `Kdf` is `{salt, memory_kib, passes}`, `Lock` is `{auth, key}`, and `Proof` is `{"password": auth}` or `{"recovery": auth}`. See "Keys".
- `Revision` is `{note, part, rev, seq, at, device, body, copy}`. `body` lists the objects of its content. **An empty `body` means that the part is deleted.**
- `token` and `key` come only once. Keep them where other programs of the device cannot read them. A device that did not ask for 180 days has to sign in again.
- `DELETE /v1/account` has a body, too.
- `links` is `{days, max_size, max_pages, max_links}`: after how many days a link may end, and how large it may be. If it is missing, the server has no links.
- `max_object` is always 8,388,608 in version 1.

### Limits

| | |
|---|---|
| A push | 1 to 1000 parts, together at most 20,000 objects. No `rev` twice, and no `part` twice but as `copy`. |
| A link | One manifest and at most 2000 pages, no `part` twice, at most 20,000 objects and 200 MiB. 50 at once in an account. `days` is one of those in `links`. |
| Opening links | 3000 requests of an address, and 50 more every second. Of one link 20,000, and 100 more every second. 40 at once from an address. All links of an account together send 5 GiB a day. Unknown links count as requests without a session. |
| Lists of `missing` and `unknown` | 20,000 entries. `forget`: 1000 notes |
| A message | 2 MiB, and 16 KiB for `accounts`, `kdf` and `sessions` |
| `user` | 3 to 64 of `a-z A-Z 0-9 . _ - @ +`. Large and small letters are the same. |
| `device` | Only the first 100 letters count. |
| `auth`, `key`, `salt` | 32 to 128, 32 to 512 and up to 64 letters |
| While you send | Not more than 30 s without a byte, and 5 min for a message. An object may take longer. |
| At once | 40 requests of an account, those that wait among them |
| How often | An account: 3000 requests, and 50 more every second. Without a session, or with a `proof`: 30 of an address, and 12 more every minute. |
| Passwords | 10 tries, and 10 more every hour |
| A part | 512 MiB after unpacking. The app reads no larger one. |
| `quota` | Counts every object as 4096 bytes at least, each revision as 160 bytes, and each object that a revision or link names as 160 bytes. |

A server may allow less often or more. Work with `too_many_requests`, and not with these numbers.

### Problems

Every other status than 2xx comes with `{error, message, objects?}`. `message` is in English and can be shown. If there is no such body, a proxy answered: treat it as no connection. The same for an `error` that you do not know: keep everything, and try again later.

| `error` | Status | What to do |
|---|---|---|
| `conflict` | 409 | The note has changes that you do not know. Get them, merge, push again. |
| `ahead` | 409 | The server was restored from a backup. Compare everything, see below. |
| `missing_objects` | 422 | Upload `objects`, then send the same push again. |
| `quota_exceeded` | 507 | The account is full. Keep the change, tell the user, go on with other notes. |
| `sign_in` | 401 | The session has ended, or name or password are wrong. |
| `wrong_proof` | 403 | The session is good, but the password or recovery code in `proof` is not. |
| `not_found` | 404 | Not there, or it belongs to somebody else. The server does not say which. |
| `taken` | 409 | Another account has this name, or this link. |
| `invalid`, `too_large` | 400, 413 | A mistake in the client. The same request will fail again. |
| `too_many_requests` | 429 | Wait some minutes. |
| `update_required` | 426 | This server does not speak your version any more. |
| `internal` | 500 | Try again later: after 5 s at first, then twice as long each time, up to some minutes. |

After a lost connection you do not know whether a request was done. Every request can be sent again: a push with the same `rev`s gets the same answer, and an object that is there already is accepted.

## Keys

All keys have 32 bytes. Keys, salts and tokens are written in URL-safe base64 without padding.

```
derive(key, label, data) = HMAC-SHA256(key, label ‖ 0x00 ‖ data)

note key    = derive(account key, "freeink note 1", note id as 16 bytes)
file key    = derive(account key, "freeink file 1", SHA-256 of the whole file)
link key    = derive(account key, "freeink link 1", link id as 16 bytes)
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

### Manifest

```json
{"title": "…", "created": 1800000000000, "word": null, "folder": "…", "pages": ["<page id>", "…"]}
```

- `title` has at most 200 letters. `created` is in milliseconds, by the clock of a device.
- `folder` is the name of the folder that the note lies in, with at most 200 letters. `null` and no field both say that it lies in none. There is no list of folders: an empty one is not sent, and a new name of a folder is a change of every note in it. Moving a note does not change `modified`.
- A client without folders must keep this field, like every other that it does not know. FreeInk has folders since 1.26, but 1.26 and 1.27 do not send them.
- A note has 1 to 2000 pages.
- With `word`, the id of a file, the note **is that `.docx`**. Its pages are blank and only tell how many there are: do not show them. See "Word files".

### Page

```json
{"template": "ruled", "items": [], "pdf": {"file": "<file id>", "page": 0, "height": 1056.0, "parts": []}}
```

The page as in a `.freeink` file, but without `id`, which is the part.

- **Units**: a page is 816 wide and 1056 high (US Letter with 96 units per inch). `x` grows to the right and `y` down, from the upper left corner. All numbers may have a fraction. Things may lie outside of the page, up to 1,000,000 from the corner.
- **Colors** are `#rrggbb`. Show another value as `#262e3a`.
- **`template`** is the paper, white but for `dark` and `darksquares` (`#243340`). Lines are 1 wide and `#d8e6f7`, and go from one edge to the other. Those marked with * are new in FreeInk 1.26. A program that does not know the paper of a page cannot show the note, and leaves it as it is.
  - `blank`, `dark`: nothing on it.
  - `ruled`: lines across, the first at 31.5 and then every 32, and a line down at 72 in `#ffced0`.
  - `narrow`*: the same, but the first at 23.5 and then every 24.
  - `graph`: lines in both directions, from 0.5 and every 32.
  - `squares`*: the same, but every 16.
  - `darksquares`*: as `graph`, in `#3b4d5c`.
  - `school`*: lines in both directions from 0.5, every 10 in `#e6edf8`, and over them every 40 in `#b9ccec`. Then a line down at 80.5 in `#ffced0`.
  - `isometric`*: triangles with sides of 32. Lines down from 0 and every 16√3, and lines that rise and fall by 1 for every √3 to the side. Those of both kinds meet the left edge at 0 and every 32, also above and below the page.
  - `cornell`*: with `b` = ⌊(height − 200) / 32⌋ × 32 − 0.5, lines across from 127.5 and every 32, as long as they are above `b`. Then in `#a9c4e6` lines across at 95.5 and at `b`, and one down between them at 232.5.
  - `dots`: from 12 and every 24 in both directions, with a radius of 1.15, in `#b8cde5`.
  - `music`: groups of 5 lines with 12 between them. The first group begins at 19.5, and the next ones every 168.
- **`pdf`** is only there on a page of an imported PDF, which then takes the place of the paper. See "PDF pages".
- **`items`** are drawn in this order, the last one on top.

### Items

Every item has a `kind`, an `id` (see "Ids") and may have `erasures`. `=` tells the value of a field that is missing.

**`"kind": "stroke"`**: a line of a pen.

| Field | |
|---|---|
| `points` | At least one of `{"x", "y", "p" = 0.5, "tx" = 0, "ty" = 0, "twist" = 0}`. `p` is the pressure from 0 to 1. `tx` and `ty` are the tilt of the pen in degrees from −90 to 90, as `tiltX` and `tiltY` of a browser, and `twist` is from 0 to 360. Leave out those three when they are 0. |
| `tool` = `pen` | `pen`, `pencil` or `highlighter` |
| `width` = 3 | 0.1 to 100. A highlighter is 5 times as wide. |
| `color` = `#262e3a` | |
| `smoothing` = `natural` | `off`, `natural` or `smooth` |
| `inkVersion` = 2 | Always write 2. |
| `cut` = `[0, 0]` | How much of the line an eraser cut away before the first and after the last point. Such an end is straight and not round. |
| `dashed` = `false` | A dashed line, see below. Not for a highlighter. Before FreeInk 1.26 it is drawn as a whole line, and the field is kept. |

Round `x` and `y` to 3 digits and `p` to 4. Nobody sees more, and notes get half as large.

**`"kind": "shape"`**: `shape` = `line`, or `arrow` (its head is at `x2`, `y2`), `rect`, `triangle` (its tip in the middle of the side `y`) or `ellipse`. From `x`, `y` to `x2`, `y2`, which may be smaller. `width` = 3, `color` = `#262e3a`. Only the outline, with round ends. There are no other shapes: FreeInk saves a star, a diamond, axes and so on as a `stroke`, and every dashed shape, too.

**`"kind": "text"`**: `text` with `\n` between lines, `x` and `y` of the upper left corner, `w` = 500 where lines wrap (1 to 10,000), `size` = 22 (1 to 200, a line is 1.44 times as high), `weight` = 400 or 600, `color` = `#262e3a`. `font` is the name of a font, and is missing for the usual one without serifs. If the device does not have it, show the usual one and keep the name.

**`"kind": "image"`**: `src` is `data:<type>;base64,<data>`, with the type `image/png`, `image/jpeg`, `image/webp` or `image/gif`. It fills the box `x`, `y`, `w`, `h`. `locked` = `false`: if it is `true`, tools do not touch the picture. A picture of 32 KiB or more becomes a file with the id `picture-<SHA-256 of its bytes>`, and `src` becomes `data:<type>;base64,@picture-<…>`. Never load a picture from another address.

**`erasures`**: what was rubbed out of this one item, and not of those below. A list of `{"width" = 20, "points": [{"x", "y"}], "even" = false, "aspect" = 1}`, each a line of a pen without smoothing and with a pressure of 0.5. With `even` it is as wide at the ends as in the middle. With `aspect`, divide `y` of the points by it, draw, and stretch the result by it again.

**How the app draws ink.** Only the points are stored, so another client may draw a simpler line. To look the same:

1. *Smoothing*: a Gaussian over the length of the line, with a sigma of 2 (`natural`) or 3.6 (`smooth`), but not across a corner. Then leave out points that are less than 0.35 or 0.65 beside the line. The pressure gets one with 4 or 6, and with 1.5 when `off`.
2. *Width* at a point: `width × pressure × tilt`, at least 0.16 and at most 2.2 times `width`.
   - Pressure below 0.5: `0.22 + 0.78 × (2p)^0.8`, above: `1 + 0.55 × (2p − 1)^0.9`. For the pencil: `0.28 + 0.72 × (2p)^0.85` and `1 + 0.58 × (2p − 1)^0.9`.
   - Tilt: `1 + 0.28 × t × s`, for the pencil 0.58. `t` is the length of (`tx`, `ty`) divided by 90, at most 1, and `s` the sine of the angle between that direction and the line.
   - The highlighter always has `5 × width`.
3. *Curve*: a centripetal Catmull-Rom spline through the points, with round ends.
4. *Ends* get thinner, but not those of the highlighter: over a tenth of the line at the start (at most 2.2 × `width`, only the pen, down to 0.62), and over 16 % at the end (at most 3.8 × `width`, down to 0.38, the pencil to 0.55). The length includes `cut`.
5. *Color*: the pen covers, the pencil has an opacity of 0.72, and the highlighter one of 0.28 and multiplies with what is below it (on dark paper it only covers). A line does not get darker where it crosses itself.
6. *Dashes*, along the curve and with its widths: a dash and a gap are each `2 × width + 4` long, but the round ends make the dash longer and the gap shorter. They begin anew at each corner. What lies between two corners is one dash if it is not longer than the larger of `6 × width` and 14. A line that was cut begins `cut[0]` further on in the pattern.

### PDF pages

`file` is the id of the PDF, `page` counts from 0, and `height` is that of the page when it is 816 wide, from 1 to 8000. Turn it as the PDF says. All pages of an import name the same file. A page may be there twice, and the file may have pages that no page of the note shows.

`parts` is missing or empty if the original is shown as it is. If the user made room between its lines, it is a list that tells what is shown where, all in units of the page:

```json
{"left": 0.0, "right": 816.0, "top": 400.0, "bottom": 956.0, "at": 500.0, "to": 1056.0, "room": false}
```

- The rows from `top` to `bottom` of the original, between `left` and `right`, are shown from `at` to `to`. Begin with white paper.
- If `top` equals `bottom`, that single row is repeated from `at` to `to`. So the lines of a table go on there.
- `room` marks the room that the user made. Other repeated rows only fill the end of a page.
- What no longer fits is on a page of its own behind it, with the same `file` and `page`.
- Items lie on the page as it is shown.

### Word files

- The file is an ordinary `.docx`, and everything is in it: text, pictures and ink. Every change gives a new file, and the file gets a new id (the app takes a random UUID). So the id tells whether two versions are the same.
- Ink is an object in a paragraph as Word writes it: `w14:contentPart` with an InkML part, inside `mc:AlternateContent` with a picture for programs that know no ink. Word shows and keeps it.
- The app writes places in thousandths of a centimetre and the pressure from 0 to 32,767. A pencil is a brush with a transparency of 71, and a highlighter one with `rasterOp` `maskPen`. The id `cut_<before>_<after>_<n>` of a trace has the `cut` of a stroke.
- A client that cannot edit a `.docx` shows it, or offers to open it in another program. It must not change the note but for its title.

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

**`folder`**: the same, with `null` for a missing field, and without a common version as if that had none. If both sides moved the note, that of the server stays. This is no conflict: send no `copy` for it, and do not tell the user.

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

Whenever something else that is local is not in the result, send the local version as a `copy`, and tell the user.

## Links

A link gives a copy of one note to everybody who has it, without an account. The copy is from one moment. Nothing that the user writes later is in it, until the client sends another copy.

**The address** is `<server>/s#<link>.<link key>`, for example `https://notes.example.org/s#3b0c1d2e4f5a4b6c8d7e9f0a1b2c3d4e.vDAx…`:

- `<server>` begins with `https://`, or with `http://` for `localhost`, `127.0.0.1` and `[::1]`. It may have a port and a path, and has no `/` at the end, no user name, `?` or `#`.
- `<link>` is a random UUID (version 4), 32 lower-case hex digits without dashes. The link key has 43 letters.
- There is one way to write it. Take away spaces around it, read it, write it again, and refuse it if that gives another text.
- A browser does not send what is behind the `#`. Never put it into a request, a log or a query yourself.
- Any device of the user can make the address again from the account key and the `link` in `GET /v1/links`. So nothing has to be stored.

**The copy** is the manifest and all pages that it names. Seal each with the link key instead of the note key, and with `link` instead of the note in `place`. Files keep their keys and are not sent again: `files` in `PUT` names their objects, so that the server keeps them.

- The manifest gets only `title`, `created`, `word` and `pages`. The `folder` is nobody else's business, and of a field that you do not know, you cannot tell.
- Every `rev` is a UUID that is the same only for the same content. `freeink-sync` takes the first 16 bytes of `derive(link key, "freeink revision 1", part ‖ SHA-256(JSON of the part))`, with `modified` = 0. Then a page that did not change is not sent again, and an interrupted upload goes on.
- Take care that all of it is from one moment. If the user writes meanwhile, begin again.

**Making and ending**

1. Upload the objects as for a push, then `PUT /v1/links/{link}`. With `missing_objects`, upload those and send it again.
2. The same request for a link that lives replaces its content and lets it live `days` from now. The one that arrives last counts.
3. `DELETE` ends it for everybody, at once and for good. A `PUT` that comes later gets `not_found`, also one that was sent earlier. So a new link always needs a new id.
4. A link also ends when its time is over, with its account, when its note is deleted (`push`) or forgotten, and when the server was restored or repaired. A `PUT` for a note that is deleted on the server gets `not_found`.
5. **A note that the server never had** can have a link, too. If the user deletes that note, there is nothing to push, so end its links yourself: look for `note` in `GET /v1/links`.

**Opening**

1. `GET /v1/shared/{link}` without a session. Never send a token: the server may be that of somebody else. `not_found` means ended, never there or no links on this server, and nobody is told which.
2. Fetch the manifest, then its pages and files, with `GET /v1/shared/{link}/{hash}`. If that gives `not_found`, the owner has sent another copy or ended the link: throw away what you have and begin again, once.
3. Make a new note of it. The note, every page, every PDF and the Word file get new ids, or a stranger could name those that the user has. Items keep theirs.

**What comes from a link was made by a stranger**, and the user did not check it. Everything that is checked for one's own notes has to be checked here before memory is used for it. `freeink-sync` takes at most 2000 pages, 16 MiB for a page after unpacking, 200 MiB for all pictures of a page as often as it shows them, and 1 GiB for everything. The same limits apply when it shares. What is left for the program is in the comment of `share::open`: no redirects, an end for every answer, room on the disk, values out of range, and pictures and files that try to do harm.

**Tell the user what goes out.** A copy has more than the page shows:

- **Rubbed-out ink.** The pixel eraser covers a line, and the points below stay in the item. That is so if any item has `erasures` that are not empty.
- **The whole PDF.** All of its pages go out, also those that no page of the note shows: compare the `pdf.page` of all pages that have this `file` with the number of pages in the PDF. What `parts` leaves out is in it, too.
- What pictures, PDFs and Word files say about themselves: names, places, older text.
- Content of a newer program that this one does not show. If `Common::new` has something in `read`, there is some.

Whoever has the link can pass it on, with the key. Ending it does not take back what somebody has opened already.

## Showing the history

- A push has one `seq`. Its ordinary revisions form a version. Its conflict copies form a separate version. To show that version, use the copy of each part that has one at that `seq`, including the manifest. Use the ordinary version for the other parts.
- For an ordinary version, take the newest revision of each part without `copy` up to that `seq`. The manifest names the pages.
- Old revisions become fewer, for each part on its own, the first ones after an hour. If one of the newest revisions is gone when you fetch it (`not_found`), it was replaced meanwhile: ask for the changes again. If a page has none that is old enough any more, show the oldest one that is left. Say so if it has none at all.
- To bring a version back, send it as a new note with a new id. Then the present one cannot get lost. It gets the `folder` in which the present one lies, or its own old one if the note is deleted.
- A deleted note is one whose newest manifest has no `body`. Its history has the last content until it is removed.

## Phones and other small devices

- **One note only**: `GET /v1/notes/{note}` has the newest revision of each part. Fetch the object of the manifest, and then only the pages that are shown. No position is needed for that.
- **A list of notes without their content**: take `changes` from 0, and fetch only the objects of manifests. Remember the revisions of the pages, and fetch a page when it is opened. The digest needs only the `rev`s, so it still tells whether everything is known. If the server no longer has that revision of a page, a newer one is in `changes`.
- **Offline**, only what was fetched can be shown. Say which notes are not on the device, and never treat a page that is not here as one that is deleted.
- **Memory**: an object takes up to 8 MiB twice, encrypted and opened. A large file can go to the disk object by object. Signing in needs 64 MiB for some seconds. If the device cannot give them, the way in is the recovery code, which needs none. Never ask the server for less.
- **Sleep**: ask for `changes` when the app comes to the front, and again after every push of your own. Use `wait` only in front. The connection may be dead after a sleep, so begin a new request. There are no messages through Apple or Google: they would learn when a user writes.
- **Stopped in the middle**: that is the same as a lost connection. Write down a push before you send it, and send the same one again.

## Clients in a browser

- The page has to come from the same address as `/v1`, for example from the proxy in front of the server. The server sends no headers for other addresses (CORS), so a browser refuses them.
- Every answer says `Cache-Control: no-store`, so that a browser writes nothing to its disk. Servers up to 0.7.0 say it only for errors, share links and `/admin`. Ask with `cache: "no-store"` for them.
- Do the work in a Web Worker. There a request may wait for its answer, and the page stays fast.
- Whoever serves the page can also serve one that sends the keys away. The encryption cannot protect against that, and the user should know it.

## Versions

**What version 1 promises**: a client that follows this document today works with every later server that speaks version 1. `GET /v1/server` stays as it is for ever, also when version 1 is gone, and `protocol` tells what the server speaks.

| Change | Where |
|---|---|
| A new field in a manifest that is not for everybody who has a link | Nothing to do: clients share only the four fields above. |
| A new field in an answer, or in a body where the server can do without it | Version 1. The other side ignores it. |
| A new request | Version 1. An older server answers `not_found`. |
| A new `error` | Version 1, but only for something that older clients do not ask for |
| A higher limit | Version 1 |
| A new field or kind of item in a page, a new field in a manifest | No matter of the protocol. The server does not see it, and others keep it, see "Keep what you do not know". |
| A new value of a field of an item, such as another `template` | The same, but older programs cannot show that item or page. They keep it. |
| Something that an older client would read wrongly in a part | A higher `format`. Write the lowest one that a part can have, so that older clients lose only the parts that need it. |
| Another encryption | Another first byte of an object, together with a higher `format` |
| A field, request or value that goes away or changes its meaning, a new value of `registration`, a lower limit, another rule for `seq`, `era` or `digest`, another way to merge that gives another result for the same three versions | Version 2 |

**When there is a version 2:**

- The server speaks both for at least 12 months, under `/v1` and `/v2`, on the same notes. After that `/v1` answers `update_required` to everything but `/v1/server`.
- A client takes the newest version that both speak. If there is none, it tells the user which of the two is too old, and goes on without the cloud.
- What an old client pushes must be complete for a new one, and the other way around. If that is impossible for a note, it is a matter of `format`: the old client leaves this note alone.
- Released vectors never change. New ones come beside them.
