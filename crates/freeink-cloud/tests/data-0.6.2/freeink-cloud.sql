PRAGMA user_version = 1;
PRAGMA foreign_keys=OFF;
BEGIN TRANSACTION;
CREATE TABLE secrets (name TEXT PRIMARY KEY, value BLOB NOT NULL) WITHOUT ROWID;
INSERT INTO secrets VALUES('era',x'fc7e77ea97d83477c22be1ff51e91ce0');
INSERT INTO secrets VALUES('names',x'667a21be643be08e2bf3eb7f4fc7eb3a6c11d6f708cc7f695a571a4f68c31a6b');
CREATE TABLE done (name TEXT PRIMARY KEY, at INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE accounts (
        id INTEGER PRIMARY KEY AUTOINCREMENT, -- a number is never used twice: it names a folder
        user TEXT NOT NULL UNIQUE,
        created INTEGER NOT NULL,
        kdf TEXT NOT NULL,
        password_auth BLOB NOT NULL,
        password_key TEXT NOT NULL,
        recovery_auth BLOB NOT NULL,
        recovery_key TEXT NOT NULL,
        quota INTEGER,
        bytes INTEGER NOT NULL DEFAULT 0,
        seq INTEGER NOT NULL DEFAULT 0,
        digest BLOB NOT NULL
    );
INSERT INTO accounts VALUES(1,'ann',1798520978,'{"salt":"qiMt00iJAjhr6aywrZREEQ","memory_kib":65536,"passes":3}',x'4088c1fe66ac4d7e19e959a7bfe5c871dc7e2f10870f1056cd1c9078e7706c10','AY-w3kX7TLwJ963kZOUU8SKxaQtNsoRx-_qtmwKua0tRXXKf8XunODKSI3QlmgRcg_C5ogzwdRXiS1kRBkmqczVi_aVlZlbJCA',x'9c5b0fa4c21be21c7e7aa2ea5813ecd8b281bc71597bb20305f6f62cd01ae675','Af5vlmT9zkQOYPg1P0uGXCAhhA9gDH96Ae5fXUkvOLqt1ZKc01mnYZt4lglz6OgSFn4Z1iFaDo25Jtj0xLYOoK17zcQTJbbRSQ',NULL,17664,1885885933027328,x'25bade664b2d0fc21dda4455175ac04b');
CREATE TABLE invites (code BLOB PRIMARY KEY, created INTEGER NOT NULL) WITHOUT ROWID;
CREATE TABLE sessions (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        account INTEGER NOT NULL REFERENCES accounts ON DELETE CASCADE,
        token BLOB NOT NULL UNIQUE,
        device TEXT NOT NULL,
        created INTEGER NOT NULL,
        used INTEGER NOT NULL
    );
CREATE TABLE notes (
        account INTEGER NOT NULL REFERENCES accounts ON DELETE CASCADE,
        note BLOB NOT NULL,
        seq INTEGER NOT NULL,
        deleted INTEGER,                      -- when
        purged INTEGER NOT NULL DEFAULT 0,    -- its content is gone, too
        PRIMARY KEY (account, note)
    ) WITHOUT ROWID;
INSERT INTO notes VALUES(1,x'1486cc579c454d8db904970a7e66412b',1,NULL,0);
INSERT INTO notes VALUES(1,x'1ff888a3ea9e46679514eea3670e3f8a',2,NULL,0);
CREATE TABLE revisions (
        account INTEGER NOT NULL REFERENCES accounts ON DELETE CASCADE,
        rev BLOB NOT NULL,
        note BLOB NOT NULL,
        part BLOB NOT NULL,
        seq INTEGER NOT NULL,
        at INTEGER NOT NULL,
        until INTEGER,                        -- when it was replaced; the newest one has none
        copy INTEGER NOT NULL,
        device TEXT NOT NULL,
        PRIMARY KEY (account, rev)
    ) WITHOUT ROWID;
INSERT INTO revisions VALUES(1,x'3277bba55e714cf18b7383468335f5e4',x'1ff888a3ea9e46679514eea3670e3f8a',x'00000000000000000000000000000000',2,1798520978,NULL,0,'laptop');
INSERT INTO revisions VALUES(1,x'42c945ce59ee4fedb34ba4e9af484229',x'1486cc579c454d8db904970a7e66412b',x'00000000000000000000000000000000',1,1798520978,NULL,0,'laptop');
INSERT INTO revisions VALUES(1,x'bb122091748043769f7e0c26eb14442e',x'1ff888a3ea9e46679514eea3670e3f8a',x'50dcb7891a1b4974ae654b6db805b33b',2,1798520978,NULL,0,'laptop');
INSERT INTO revisions VALUES(1,x'ee16009c38324fa8ba9c6fdcd03333a8',x'1486cc579c454d8db904970a7e66412b',x'4d7fff0e83f745cd8837d94b41a461b4',1,1798520978,NULL,0,'laptop');
CREATE TABLE objects (
        account INTEGER NOT NULL REFERENCES accounts ON DELETE CASCADE,
        hash BLOB NOT NULL,
        size INTEGER NOT NULL,
        added INTEGER NOT NULL,               -- or asked for
        PRIMARY KEY (account, hash)
    ) WITHOUT ROWID;
INSERT INTO objects VALUES(1,x'678a43ab88262e3cd331ae8b2277db6fd0cf02482bbfce5247aa655037c11a84',149,1798520978);
INSERT INTO objects VALUES(1,x'6b7d78a9106fbe16626ec193b899f02e10958e93b61b648fa736dfe3453210d7',111,1798520978);
INSERT INTO objects VALUES(1,x'b516dfff428836217d74d009f524ae3d169f1c6e4fa6d29bea166b81a87a5583',150,1798520978);
INSERT INTO objects VALUES(1,x'f9c2560d4d5025f17513519ab071c743c184db3bb8ec7b238e641e6bd91777a6',104,1798520978);
CREATE TABLE revision_objects (
        account INTEGER NOT NULL,
        rev BLOB NOT NULL,
        n INTEGER NOT NULL,
        hash BLOB NOT NULL,
        body INTEGER NOT NULL,
        PRIMARY KEY (account, rev, n),
        FOREIGN KEY (account, rev) REFERENCES revisions ON DELETE CASCADE
    ) WITHOUT ROWID;
INSERT INTO revision_objects VALUES(1,x'3277bba55e714cf18b7383468335f5e4',0,x'678a43ab88262e3cd331ae8b2277db6fd0cf02482bbfce5247aa655037c11a84',1);
INSERT INTO revision_objects VALUES(1,x'42c945ce59ee4fedb34ba4e9af484229',0,x'b516dfff428836217d74d009f524ae3d169f1c6e4fa6d29bea166b81a87a5583',1);
INSERT INTO revision_objects VALUES(1,x'bb122091748043769f7e0c26eb14442e',0,x'6b7d78a9106fbe16626ec193b899f02e10958e93b61b648fa736dfe3453210d7',1);
INSERT INTO revision_objects VALUES(1,x'ee16009c38324fa8ba9c6fdcd03333a8',0,x'f9c2560d4d5025f17513519ab071c743c184db3bb8ec7b238e641e6bd91777a6',1);
CREATE TABLE removed (account INTEGER NOT NULL, hash BLOB, at INTEGER NOT NULL);
PRAGMA writable_schema=ON;
CREATE TABLE IF NOT EXISTS sqlite_sequence(name,seq);
DELETE FROM sqlite_sequence;
INSERT INTO sqlite_sequence VALUES('accounts',1);
INSERT INTO sqlite_sequence VALUES('sessions',1);
CREATE INDEX sessions_of ON sessions (account);
CREATE UNIQUE INDEX newest ON revisions (account, note, part) WHERE until IS NULL;
CREATE INDEX feed ON revisions (account, seq) WHERE until IS NULL;
CREATE INDEX history ON revisions (account, note, part, seq);
CREATE INDEX objects_added ON objects (added);
CREATE INDEX object_uses ON revision_objects (account, hash);
CREATE INDEX removed_at ON removed (at);
PRAGMA writable_schema=OFF;
COMMIT;
