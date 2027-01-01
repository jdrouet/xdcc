//! Searches the index by words of the file name.

use std::fmt;
use std::path::Path;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, params};
use serde::{Serialize, Serializer};

use crate::announcement::PackNumber;
use crate::index::{self, IndexError};

/// In characters.
pub const MAX_CHARS: usize = 200;
pub const MAX_WORDS: usize = 20;
const PAGE: usize = 50;

/// What a user typed, ready to be searched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    expression: String,
}

impl Query {
    pub fn parse(text: &str) -> Result<Self, QueryError> {
        if text.chars().count() > MAX_CHARS {
            return Err(QueryError::TooLong);
        }
        // Quoted, so nothing typed is an operator. A word has no quote.
        let words: Vec<_> = index::words(text)
            .map(|word| format!("\"{word}\"*"))
            .collect();
        match words.len() {
            0 => Err(QueryError::NoWords),
            1..=MAX_WORDS => Ok(Self {
                expression: words.join(" "),
            }),
            _ => Err(QueryError::TooManyWords),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryError {
    TooLong,
    NoWords,
    TooManyWords,
}

/// The last pack of a page, where the next one starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cursor {
    file_name: String,
    network: String,
    bot_key: String,
    number: u32,
}

impl Cursor {
    pub fn parse(text: &str) -> Result<Self, InvalidCursor> {
        let json = URL_SAFE_NO_PAD.decode(text).map_err(|_| InvalidCursor)?;
        let (file_name, network, bot_key, number) =
            serde_json::from_slice(&json).map_err(|_| InvalidCursor)?;
        Ok(Self {
            file_name,
            network,
            bot_key,
            number,
        })
    }
}

impl fmt::Display for Cursor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let key = (&self.file_name, &self.network, &self.bot_key, self.number);
        let json = serde_json::to_vec(&key).map_err(|_| fmt::Error)?;
        f.write_str(&URL_SAFE_NO_PAD.encode(json))
    }
}

impl Serialize for Cursor {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidCursor;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Page {
    pub packs: Vec<FoundPack>,
    /// `None` when nothing follows.
    pub next: Option<Cursor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FoundPack {
    pub network: String,
    pub bot: String,
    pub number: u32,
    pub file_name: String,
    pub approximate_size: u64,
    /// In seconds since 1970.
    pub last_seen: u64,
    #[serde(skip)]
    bot_key: String,
}

impl FoundPack {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            network: row.get("network")?,
            bot: row.get("bot")?,
            number: row.get("number")?,
            file_name: row.get("file_name")?,
            approximate_size: row.get("approximate_size")?,
            last_seen: row.get("last_seen")?,
            bot_key: row.get("bot_key")?,
        })
    }
}

/// A read-only connection to an index, so a search never waits for the writer.
pub struct Reader {
    database: Connection,
}

impl Reader {
    /// Opens a database that [`index::Index`] has migrated.
    pub fn open(path: &Path) -> Result<Self, IndexError> {
        let path = index::absolute(path)?;
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let database = Connection::open_with_flags(&path, flags).and_then(|database| {
            database.busy_timeout(Duration::from_secs(2))?;
            Ok(database)
        });
        match database {
            Ok(database) => Ok(Self { database }),
            Err(source) => Err(IndexError::Database { path, source }),
        }
    }

    /// The pack a bot announced under this number, with the name written as it last was.
    pub fn pack(
        &self,
        network: &str,
        bot: &str,
        number: PackNumber,
    ) -> rusqlite::Result<Option<FoundPack>> {
        // A change of case mapping can leave two rows: the latest wins.
        let mut statement = self.database.prepare(
            "SELECT network, bot_key, number, bot, file_name, approximate_size, last_seen
             FROM packs
             WHERE network = ?1 AND bot = ?2 AND number = ?3
             ORDER BY last_seen DESC
             LIMIT 1",
        )?;
        let pack = statement.query_row(params![network, bot, number.get()], FoundPack::read);
        pack.optional()
    }

    /// The packs after the cursor. Fails as interrupted once `cancelled` returns true.
    pub fn search(
        &mut self,
        query: &Query,
        after: Option<&Cursor>,
        cancelled: impl FnMut() -> bool + Send + 'static,
    ) -> rusqlite::Result<Page> {
        self.database.progress_handler(1000, Some(cancelled))?;
        let page = self.page(query, after);
        self.database.progress_handler(0, None::<fn() -> bool>)?;
        page
    }

    fn page(&self, query: &Query, after: Option<&Cursor>) -> rusqlite::Result<Page> {
        let mut statement = self.database.prepare(
            "SELECT network, bot_key, number, bot, file_name, approximate_size, last_seen
             FROM pack_words JOIN packs ON packs.id = pack_words.rowid
             WHERE pack_words MATCH ?1
                 AND (?2 IS NULL
                     OR (file_name COLLATE NOCASE, network, bot_key, number) > (?2, ?3, ?4, ?5))
             ORDER BY file_name COLLATE NOCASE, network, bot_key, number
             LIMIT ?6",
        )?;
        let mut packs = statement
            .query_map(
                params![
                    query.expression,
                    after.map(|cursor| &cursor.file_name),
                    after.map(|cursor| &cursor.network),
                    after.map(|cursor| &cursor.bot_key),
                    after.map(|cursor| cursor.number),
                    // One more than a page tells whether something follows.
                    PAGE + 1,
                ],
                FoundPack::read,
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let more = packs.len() > PAGE;
        packs.truncate(PAGE);
        let next = packs.last().filter(|_| more).map(|pack| Cursor {
            file_name: pack.file_name.clone(),
            network: pack.network.clone(),
            bot_key: pack.bot_key.clone(),
            number: pack.number,
        });
        Ok(Page { packs, next })
    }
}
