use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::Connection;
use xdcc_daemon::announcement::Announcement;
use xdcc_daemon::index::{Index, IndexError, Pack};

// network, bot_key, number, bot, file_name, approximate_size, last_seen.
type Row = (String, String, u32, String, String, i64, i64);

fn fresh(test: &str) -> PathBuf {
    let dir = crate::temp_dir("index", test);
    for name in ["packs.db", "packs.db-wal", "packs.db-shm"] {
        let _ = fs::remove_file(dir.join(name));
    }
    dir.join("packs.db")
}

fn pack(network: &str, bot: &str, text: &str, seen: u64) -> Pack {
    Pack {
        network: network.to_owned(),
        bot: bot.to_owned(),
        bot_key: bot.to_lowercase(),
        announcement: Announcement::parse(text).unwrap(),
        last_seen: UNIX_EPOCH + Duration::from_secs(seen),
    }
}

fn record(path: &Path, packs: &[Pack]) {
    let index = Index::open(path).unwrap();
    for pack in packs {
        index.record(pack).unwrap();
    }
}

fn rows(path: &Path) -> Vec<Row> {
    let database = Connection::open(path).unwrap();
    let mut query = database
        .prepare(
            "SELECT network, bot_key, number, bot, file_name, approximate_size, last_seen
             FROM packs ORDER BY network, bot_key, number",
        )
        .unwrap();
    query
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
            ))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn row(network: &str, bot: &str, number: u32, file_name: &str, size: i64, seen: i64) -> Row {
    (
        network.to_owned(),
        bot.to_lowercase(),
        number,
        bot.to_owned(),
        file_name.to_owned(),
        size,
        seen,
    )
}

/// The number and file name of the packs that have the word.
fn matching(path: &Path, word: &str) -> Vec<(u32, String)> {
    let database = Connection::open(path).unwrap();
    let mut query = database
        .prepare(
            "SELECT packs.number, packs.file_name
             FROM pack_words JOIN packs ON packs.id = pack_words.rowid
             WHERE pack_words MATCH ?1 ORDER BY packs.number",
        )
        .unwrap();
    query
        .query_map([word], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

fn found(number: u32, file_name: &str) -> (u32, String) {
    (number, file_name.to_owned())
}

#[test]
fn stores_a_pack() {
    fn assert_send<T: Send>() {}
    assert_send::<Index>();

    let path = fresh("stores");
    let mut early = pack("made-up", "PackBot", "#2 1x [1M] b.mkv", 0);
    early.last_seen = SystemTime::UNIX_EPOCH - Duration::from_secs(60);
    record(
        &path,
        &[pack("made-up", "PackBot", "#1 1x [1K] a.mkv", 100), early],
    );

    assert_eq!(
        rows(&path),
        [
            row("made-up", "PackBot", 1, "a.mkv", 1024, 100),
            row("made-up", "PackBot", 2, "b.mkv", 1 << 20, 0),
        ]
    );
}

#[test]
fn a_repeated_announcement_only_moves_last_seen() {
    let path = fresh("repeated");
    let text = "#1 1x [1K] a.mkv";
    record(
        &path,
        &[
            pack("made-up", "PackBot", text, 100),
            pack("made-up", "PackBot", text, 200),
        ],
    );

    assert_eq!(
        rows(&path),
        [row("made-up", "PackBot", 1, "a.mkv", 1024, 200)]
    );
}

#[test]
fn a_reused_number_shows_the_new_file() {
    let path = fresh("reused");
    record(
        &path,
        &[
            pack("made-up", "PackBot", "#1 1x [1K] a.mkv", 100),
            pack("made-up", "PackBot", "#1 1x [2K] b.mkv", 200),
        ],
    );

    assert_eq!(
        rows(&path),
        [row("made-up", "PackBot", 1, "b.mkv", 2048, 200)]
    );
}

#[test]
fn the_same_bot_on_two_networks_has_two_entries() {
    let path = fresh("networks");
    let text = "#1 1x [1K] a.mkv";
    record(
        &path,
        &[
            pack("made-up", "PackBot", text, 100),
            pack("other", "PackBot", text, 100),
        ],
    );

    assert_eq!(
        rows(&path),
        [
            row("made-up", "PackBot", 1, "a.mkv", 1024, 100),
            row("other", "PackBot", 1, "a.mkv", 1024, 100),
        ]
    );
}

#[test]
fn names_differing_by_case_are_one_bot() {
    let path = fresh("case");
    let text = "#1 1x [1K] a.mkv";
    record(
        &path,
        &[
            pack("made-up", "PackBot", text, 100),
            pack("made-up", "PACKBOT", text, 200),
        ],
    );

    assert_eq!(
        rows(&path),
        [row("made-up", "PACKBOT", 1, "a.mkv", 1024, 200)]
    );
}

#[test]
fn keeps_the_packs_when_reopened() {
    let path = fresh("reopened");
    record(
        &path,
        &[pack("made-up", "PackBot", "#1 1x [1K] a.mkv", 100)],
    );
    record(&path, &[]);

    let mode: String = Connection::open(&path)
        .unwrap()
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "wal");

    assert_eq!(
        rows(&path),
        [row("made-up", "PackBot", 1, "a.mkv", 1024, 100)]
    );
}

#[test]
fn refuses_a_database_it_cannot_use() {
    let path = fresh("refused");
    let refused = |path: &Path| -> (IndexError, String) {
        let error = Index::open(path).err().unwrap();
        let message = error.to_string();
        assert!(message.contains(path.to_str().unwrap()), "{message}");
        (error, message)
    };

    let missing = path.with_file_name("missing").join("packs.db");
    assert!(matches!(refused(&missing).0, IndexError::Database { .. }));

    fs::write(&path, "not a database, ".repeat(100)).unwrap();
    let (error, message) = refused(&path);
    assert!(matches!(error, IndexError::Database { .. }));
    assert!(message.contains("not a database"), "{message}");

    for version in [3, -1] {
        let path = fresh("refused");
        Connection::open(&path)
            .unwrap()
            .pragma_update(None, "user_version", version)
            .unwrap();
        let (error, message) = refused(&path);
        assert!(matches!(error, IndexError::Version { .. }));
        assert!(
            message.ends_with(&format!("unknown version {version}")),
            "{message}"
        );
    }

    assert!(matches!(refused(Path::new("")).0, IndexError::Path { .. }));
}

#[test]
fn refuses_a_read_only_database() {
    let path = fresh("read_only");
    drop(Index::open(&path).unwrap());
    let set_mode = |mode| fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();

    set_mode(0o444);
    // Root writes whatever the permissions.
    if fs::OpenOptions::new().write(true).open(&path).is_ok() {
        set_mode(0o644);
        return;
    }
    let opened = Index::open(&path);
    set_mode(0o644);

    assert!(matches!(opened, Err(IndexError::Database { .. })));
}

#[test]
fn makes_the_packs_of_an_older_database_searchable() {
    let path = fresh("upgraded");
    let database = Connection::open(&path).unwrap();
    database
        .execute_batch(include_str!("../../migrations/0001_packs.sql"))
        .unwrap();
    database
        .execute_batch(
            "INSERT INTO packs VALUES
                 ('made-up', 'packbot', 1, 'PackBot', 'Old_Caf\u{e9}.S01[x].mkv', 1024, 100),
                 ('other', 'packbot', 2, 'PackBot', 'Cre\u{300}me-brulee.mkv', 2048, 200);
             PRAGMA user_version = 1;",
        )
        .unwrap();
    drop(database);
    let before = rows(&path);

    record(&path, &[]);

    assert_eq!(rows(&path), before);
    for word in ["old", "cafe", "s01", "x"] {
        assert_eq!(
            matching(&path, word),
            [found(1, "Old_Caf\u{e9}.S01[x].mkv")],
            "{word}"
        );
    }
    assert_eq!(
        matching(&path, "creme"),
        [found(2, "Cre\u{300}me-brulee.mkv")]
    );
}

#[test]
fn a_reused_number_replaces_the_words() {
    let path = fresh("words_reused");
    record(
        &path,
        &[
            pack("made-up", "PackBot", "#1 1x [1K] first.mkv", 100),
            pack("made-up", "PackBot", "#1 1x [2K] second.mkv", 200),
        ],
    );

    assert_eq!(matching(&path, "first"), []);
    assert_eq!(matching(&path, "second"), [found(1, "second.mkv")]);
}

#[test]
fn a_repeated_announcement_leaves_the_words() {
    let path = fresh("words_repeated");
    let text = "#1 1x [1K] a.mkv";
    // Any write to the word index changes its blocks.
    let blocks = || -> Vec<(i64, Vec<u8>)> {
        let database = Connection::open(&path).unwrap();
        let mut query = database
            .prepare("SELECT id, block FROM pack_words_data ORDER BY id")
            .unwrap();
        query
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };
    record(&path, &[pack("made-up", "PackBot", text, 100)]);
    let before = blocks();

    record(&path, &[pack("made-up", "PackBot", text, 200)]);

    assert_eq!(blocks(), before);
    assert_eq!(matching(&path, "a"), [found(1, "a.mkv")]);
}

#[test]
fn the_words_follow_their_pack_through_a_vacuum() {
    let path = fresh("words_vacuum");
    record(
        &path,
        &[
            pack("made-up", "PackBot", "#1 1x [1K] first.mkv", 100),
            pack("made-up", "PackBot", "#2 1x [1K] second.mkv", 100),
            pack("made-up", "PackBot", "#3 1x [1K] third.mkv", 100),
        ],
    );

    Connection::open(&path)
        .unwrap()
        .execute_batch("DELETE FROM packs WHERE number = 1; VACUUM;")
        .unwrap();

    assert_eq!(matching(&path, "first"), []);
    assert_eq!(matching(&path, "second"), [found(2, "second.mkv")]);
    assert_eq!(matching(&path, "third"), [found(3, "third.mkv")]);
}
