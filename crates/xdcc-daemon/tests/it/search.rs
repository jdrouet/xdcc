use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rusqlite::ErrorCode;
use xdcc_daemon::announcement::{Announcement, PackNumber};
use xdcc_daemon::index::{Index, IndexError, Pack};
use xdcc_daemon::search::{Cursor, FoundPack, InvalidCursor, Page, Query, QueryError, Reader};

fn fresh(test: &str) -> PathBuf {
    let dir = crate::temp_dir("search", test);
    for name in ["packs.db", "packs.db-wal", "packs.db-shm"] {
        let _ = fs::remove_file(dir.join(name));
    }
    dir.join("packs.db")
}

fn pack(network: &str, bot: &str, number: u32, file_name: &str) -> Pack {
    Pack {
        network: network.to_owned(),
        bot: bot.to_owned(),
        bot_key: bot.to_lowercase(),
        announcement: Announcement::parse(&format!("#{number} 1x [1K] {file_name}")).unwrap(),
        last_seen: UNIX_EPOCH + Duration::from_secs(100),
    }
}

fn numbered(numbers: std::ops::RangeInclusive<u32>) -> Vec<Pack> {
    numbers
        .map(|n| pack("made-up", "PackBot", n, &format!("file.{n:04}.mkv")))
        .collect()
}

fn index(test: &str, packs: &[Pack]) -> (PathBuf, Index) {
    let path = fresh(test);
    let index = Index::open(&path).unwrap();
    for pack in packs {
        index.record(pack).unwrap();
    }
    (path, index)
}

fn search(path: &Path, text: &str, after: Option<&Cursor>) -> Page {
    let query = Query::parse(text).unwrap();
    Reader::open(path)
        .unwrap()
        .search(&query, after, || false)
        .unwrap()
}

fn names(path: &Path, text: &str) -> Vec<String> {
    let page = search(path, text, None);
    page.packs.into_iter().map(|pack| pack.file_name).collect()
}

/// Every page, following `next`. Calls `between` after the first.
fn all(path: &Path, text: &str, between: impl FnOnce()) -> (Vec<FoundPack>, Vec<usize>) {
    let mut page = search(path, text, None);
    between();
    let mut sizes = vec![page.packs.len()];
    let mut packs = page.packs;
    while let Some(next) = page.next {
        let next = Cursor::parse(&next.to_string()).unwrap();
        page = search(path, text, Some(&next));
        sizes.push(page.packs.len());
        packs.extend(page.packs);
    }
    (packs, sizes)
}

#[test]
fn finds_the_words_in_any_order_and_case() {
    let name = "Made.Up.Show.S01E02.mkv";
    let (path, _index) = index("order", &[pack("made-up", "PackBot", 1, name)]);

    for text in ["made show", "SHOW Made", "s01", "sho s01e0 mkv"] {
        assert_eq!(names(&path, text), [name], "{text}");
    }
    for text in ["e02", "how", "made other"] {
        assert!(names(&path, text).is_empty(), "{text}");
    }
}

#[test]
fn ignores_accents_emojis_and_punctuation() {
    let packs = [
        pack("made-up", "PackBot", 1, "Caf\u{e9}_noir.mkv"),
        pack("made-up", "PackBot", 2, "Cre\u{300}me-brulee.mkv"),
        pack("made-up", "PackBot", 3, "Party\u{1f389}Time.mkv"),
    ];
    let (path, _index) = index("accents", &packs);

    for (text, number) in [
        ("cafe noir", 1),
        ("CAF\u{c9}", 1),
        ("cafe\u{301}", 1),
        ("cr\u{e8}me brulee", 2),
        ("creme", 2),
        ("party time", 3),
        ("time\u{1f389}party", 3),
        ("cafe_noir.mkv", 1),
        ("creme-brulee", 2),
    ] {
        let found = search(&path, text, None).packs;
        assert_eq!(
            found.iter().map(|pack| pack.number).collect::<Vec<_>>(),
            [number],
            "{text}"
        );
    }
}

#[test]
fn reads_nothing_typed_as_an_operator() {
    let name = "or.near.file_name.not.mkv";
    let packs = [
        pack("made-up", "PackBot", 1, name),
        pack("made-up", "PackBot", 2, "other.mkv"),
    ];
    let (path, _index) = index("operators", &packs);

    for text in [
        "\"near\"",
        "near*",
        "OR",
        "NEAR(or",
        "file_name:near",
        "-not",
        "^or +near",
    ] {
        assert_eq!(names(&path, text), [name], "{text}");
    }
    assert!(names(&path, "near OR other").is_empty());
    // A word that the tokenizer drops entirely.
    assert!(names(&path, "\u{301}").is_empty());
}

#[test]
fn limits_the_query() {
    assert_eq!(Query::parse(""), Err(QueryError::NoWords));
    assert_eq!(Query::parse(" .-_\"*"), Err(QueryError::NoWords));
    assert!(Query::parse(&"\u{e9}".repeat(200)).is_ok());
    assert_eq!(Query::parse(&"a".repeat(201)), Err(QueryError::TooLong));
    assert_eq!(Query::parse(&".".repeat(201)), Err(QueryError::TooLong));
    assert!(Query::parse(&"a ".repeat(20)).is_ok());
    assert_eq!(
        Query::parse(&"a ".repeat(21)),
        Err(QueryError::TooManyWords)
    );
}

#[test]
fn gives_50_packs_a_page() {
    for (count, expected) in [(50, vec![50]), (51, vec![50, 1]), (101, vec![50, 50, 1])] {
        let (path, _index) = index("pages", &numbered(1..=count));

        let (packs, sizes) = all(&path, "file", || {});

        assert_eq!(sizes, expected);
        let numbers: Vec<_> = packs.iter().map(|pack| pack.number).collect();
        assert_eq!(numbers, (1..=count).collect::<Vec<_>>());
    }
}

#[test]
fn pages_through_equal_names_while_packs_are_added() {
    let mut packs = Vec::new();
    for number in 1..=20 {
        for network in ["made-up", "other"] {
            for bot in ["PackBot", "SpareBot"] {
                let name = if number % 2 == 0 {
                    "Same.mkv"
                } else {
                    "same.MKV"
                };
                packs.push(pack(network, bot, number, name));
            }
        }
    }
    let (path, index) = index("equal", &packs);

    let (found, sizes) = all(&path, "same", || {
        // One sorts before the first page, one after the last.
        index
            .record(&pack("made-up", "PackBot", 100, "Same.a"))
            .unwrap();
        index
            .record(&pack("made-up", "PackBot", 101, "same.z"))
            .unwrap();
    });

    assert_eq!(sizes, [50, 31]);
    let found: Vec<_> = found
        .iter()
        .map(|pack| (pack.network.as_str(), pack.bot.as_str(), pack.number))
        .collect();
    let mut expected: Vec<_> = packs
        .iter()
        .map(|pack| {
            let number = pack.announcement.number.get();
            (pack.network.as_str(), pack.bot.as_str(), number)
        })
        .collect();
    expected.sort_unstable();
    expected.push(("made-up", "PackBot", 101));
    assert_eq!(found, expected);
}

#[test]
fn orders_by_name_ignoring_case() {
    let packs = [
        pack("made-up", "PackBot", 1, "b.mkv"),
        pack("made-up", "PackBot", 2, "C.mkv"),
        pack("made-up", "PackBot", 3, "a.mkv"),
    ];
    let (path, _index) = index("names", &packs);

    assert_eq!(names(&path, "mkv"), ["a.mkv", "b.mkv", "C.mkv"]);
}

#[test]
fn serialises_a_page_for_the_api() {
    let (path, _index) = index("json", &numbered(1..=51));

    let mut page = search(&path, "file", None);
    let next = page.next.clone().unwrap().to_string();
    page.packs.truncate(1);

    assert_eq!(
        serde_json::to_string(&page).unwrap(),
        format!(
            r#"{{"packs":[{{"network":"made-up","bot":"PackBot","number":1,"file_name":"file.0001.mkv","approximate_size":1024,"last_seen":100}}],"next":"{next}"}}"#
        )
    );
    assert_eq!(
        serde_json::to_string(&search(&path, "nothing", None)).unwrap(),
        r#"{"packs":[],"next":null}"#
    );
}

#[test]
fn refuses_a_malformed_cursor() {
    let encoded = [
        "not json",
        "{}",
        r#"["a","b","c"]"#,
        r#"["a","b","c",1,2]"#,
        r#"["a","b","c",-1]"#,
        r#"["a","b","c","1"]"#,
    ]
    .map(|json| URL_SAFE_NO_PAD.encode(json));
    let padded = format!("{}=", URL_SAFE_NO_PAD.encode(r#"["a","b","c",10]"#));

    for text in encoded.iter().map(String::as_str).chain(["", "%", &padded]) {
        assert_eq!(Cursor::parse(text), Err(InvalidCursor), "{text}");
    }
}

#[test]
fn stops_when_cancelled() {
    let (path, _index) = index("cancelled", &numbered(1..=500));
    let query = Query::parse("file").unwrap();
    let mut reader = Reader::open(&path).unwrap();

    let error = reader.search(&query, None, || true).unwrap_err();

    assert_eq!(
        error.sqlite_error_code(),
        Some(ErrorCode::OperationInterrupted)
    );
    // The handler does not outlive its search.
    assert_eq!(
        reader.search(&query, None, || false).unwrap().packs.len(),
        50
    );
}

#[test]
fn searches_while_the_index_is_written() {
    let (path, index) = index("concurrent", &numbered(1..=100));
    let query = Query::parse("file").unwrap();
    let mut reader = Reader::open(&path).unwrap();

    let writer = thread::spawn(move || {
        for pack in numbered(101..=600) {
            index.record(&pack).unwrap();
        }
    });
    loop {
        let done = writer.is_finished();
        let page = reader.search(&query, None, || false).unwrap();
        assert_eq!(page.packs.len(), 50);
        if done {
            break;
        }
    }
    writer.join().unwrap();
}

#[test]
fn opens_only_an_existing_database() {
    let path = fresh("missing");

    assert!(matches!(
        Reader::open(&path),
        Err(IndexError::Database { .. })
    ));
    assert!(!path.exists());
    assert!(matches!(
        Reader::open(Path::new("")),
        Err(IndexError::Path { .. })
    ));
}

fn find(path: &Path, network: &str, bot: &str, number: u32) -> Option<FoundPack> {
    let number = PackNumber::new(number).unwrap();
    let reader = Reader::open(path).unwrap();
    reader.pack(network, bot, number).unwrap()
}

#[test]
fn finds_one_pack_by_network_bot_and_number() {
    let packs = [
        pack("made-up", "PackBot", 1, "one.mkv"),
        pack("made-up", "PackBot", 2, "two.mkv"),
        pack("other", "PackBot", 1, "elsewhere.mkv"),
        pack("made-up", "OtherBot", 1, "another.mkv"),
    ];
    let (path, _index) = index("one-pack", &packs);

    let found = find(&path, "made-up", "PackBot", 1).unwrap();

    assert_eq!(found.file_name, "one.mkv");
    assert_eq!((found.bot.as_str(), found.number), ("PackBot", 1));
    assert_eq!((found.approximate_size, found.last_seen), (1024, 100));
    for (network, bot, number) in [
        ("missing", "PackBot", 1),
        ("made-up", "MissingBot", 1),
        // The name as last written, not its folded key.
        ("made-up", "packbot", 1),
        ("made-up", "PackBot", 3),
    ] {
        assert_eq!(find(&path, network, bot, number), None, "{network} {bot}");
    }
    assert_eq!(PackNumber::new(0), None);
}

#[test]
fn finds_the_latest_of_two_rows_of_a_bot() {
    // The same name folded with two case mappings.
    let mut old = pack("made-up", "Bot[1]", 1, "old.mkv");
    old.bot_key = "bot[1]".to_owned();
    let mut new = pack("made-up", "Bot[1]", 1, "new.mkv");
    new.bot_key = "bot{1}".to_owned();
    new.last_seen = UNIX_EPOCH + Duration::from_secs(200);

    for (test, packs) in [
        ("two-rows", [old.clone(), new.clone()]),
        ("two-rows-reversed", [new, old]),
    ] {
        let (path, _index) = index(test, &packs);

        let found = find(&path, "made-up", "Bot[1]", 1).unwrap();

        assert_eq!(found.file_name, "new.mkv");
    }
}

#[test]
fn takes_quotes_in_names_as_text() {
    let bot = "Bot'\"--";
    let name = "it's \"made\" up.mkv";
    let (path, _index) = index("quotes", &[pack("o'net", bot, 1, name)]);

    assert_eq!(find(&path, "o'net", bot, 1).unwrap().file_name, name);
    assert_eq!(find(&path, "o'net", "' OR 1=1 --", 1), None);
}
