//! The packs seen in announcements, kept in SQLite.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::functions::FunctionFlags;
use rusqlite::{Connection, TransactionBehavior, params};

use crate::announcement::Announcement;

const MIGRATIONS: [&str; 2] = [
    include_str!("../migrations/0001_packs.sql"),
    include_str!("../migrations/0002_pack_words.sql"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pack {
    pub network: String,
    pub bot: String,
    /// The nickname folded with the case mapping of the network.
    pub bot_key: String,
    pub announcement: Announcement,
    pub last_seen: SystemTime,
}

pub struct Index {
    database: Connection,
}

impl Index {
    /// Opens or creates the database and migrates it.
    pub fn open(path: &Path) -> Result<Self, IndexError> {
        let path = absolute(path)?;
        let failed = |source| IndexError::Database {
            path: path.clone(),
            source,
        };
        let mut database = Connection::open(&path).map_err(failed)?;
        // The migrations and the triggers of packs call it.
        database
            .create_scalar_function(
                "search_words",
                1,
                FunctionFlags::SQLITE_UTF8
                    | FunctionFlags::SQLITE_DETERMINISTIC
                    | FunctionFlags::SQLITE_INNOCUOUS,
                |context| {
                    let text: String = context.get(0)?;
                    Ok(words(&text).collect::<Vec<_>>().join(" "))
                },
            )
            .map_err(failed)?;
        database
            .pragma_update(None, "journal_mode", "WAL")
            .map_err(failed)?;
        let transaction = database
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(failed)?;
        let version: i64 = transaction
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(failed)?;
        let Some(pending) = usize::try_from(version)
            .ok()
            .and_then(|applied| MIGRATIONS.get(applied..))
        else {
            return Err(IndexError::Version { path, version });
        };
        for migration in pending {
            transaction.execute_batch(migration).map_err(failed)?;
        }
        // Written even when unchanged: a read-only file fails here.
        transaction
            .pragma_update(None, "user_version", MIGRATIONS.len())
            .map_err(failed)?;
        transaction.commit().map_err(failed)?;
        Ok(Self { database })
    }

    /// Adds the pack, or refreshes the one with the same network, bot and number.
    pub fn record(&self, pack: &Pack) -> rusqlite::Result<()> {
        let last_seen = pack
            .last_seen
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        self.database.execute(
            "INSERT INTO packs
                 (network, bot_key, number, bot, file_name, approximate_size, last_seen)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (network, bot_key, number) DO UPDATE SET
                 bot = excluded.bot,
                 file_name = excluded.file_name,
                 approximate_size = excluded.approximate_size,
                 last_seen = excluded.last_seen",
            params![
                pack.network,
                pack.bot_key,
                pack.announcement.number.get(),
                pack.bot,
                pack.announcement.file_name,
                pack.announcement.approximate_size,
                last_seen,
            ],
        )?;
        Ok(())
    }
}

pub(crate) fn absolute(path: &Path) -> Result<PathBuf, IndexError> {
    // SQLite reads "" and ":memory:" as temporary databases.
    std::path::absolute(path).map_err(|source| IndexError::Path {
        path: path.to_owned(),
        source,
    })
}

/// The words of a file name, as they are indexed and searched.
pub(crate) fn words(text: &str) -> impl Iterator<Item = &str> {
    // Combining accents stay in their word.
    text.split(|c: char| !(c.is_alphanumeric() || ('\u{300}'..='\u{36F}').contains(&c)))
        .filter(|word| !word.is_empty())
}

/// Why the database cannot be used.
#[derive(Debug)]
pub enum IndexError {
    Path {
        path: PathBuf,
        source: io::Error,
    },
    Database {
        path: PathBuf,
        source: rusqlite::Error,
    },
    Version {
        path: PathBuf,
        version: i64,
    },
}

impl fmt::Display for IndexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (path, reason) = match self {
            Self::Path { path, source } => (path, source.to_string()),
            Self::Database { path, source } => (path, source.to_string()),
            Self::Version { path, version } => (path, format!("unknown version {version}")),
        };
        write!(f, "cannot use database {}: {reason}", path.display())
    }
}

impl std::error::Error for IndexError {}
