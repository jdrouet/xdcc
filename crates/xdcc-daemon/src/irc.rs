//! The part of the IRC protocol the daemon needs.

use std::fmt;
use std::io;

use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};

/// A line received from a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub prefix: Option<String>,
    pub command: String,
    pub params: Vec<String>,
}

impl Message {
    /// Returns `None` for a malformed line. Message tags are dropped.
    pub fn parse(line: &[u8]) -> Option<Self> {
        if line.contains(&0) {
            return None;
        }
        let line = String::from_utf8_lossy(line);
        let mut rest = line.trim_end_matches(['\r', '\n']);
        if let Some(tagged) = rest.strip_prefix('@') {
            rest = tagged.split_once(' ')?.1.trim_start_matches(' ');
        }
        let mut prefix = None;
        if let Some(prefixed) = rest.strip_prefix(':') {
            let (name, tail) = prefixed.split_once(' ')?;
            if name.is_empty() {
                return None;
            }
            prefix = Some(name.to_owned());
            rest = tail.trim_start_matches(' ');
        }
        let (command, mut rest) = rest.split_once(' ').unwrap_or((rest, ""));
        let numeric = command.len() == 3 && command.bytes().all(|b| b.is_ascii_digit());
        let word = !command.is_empty() && command.bytes().all(|b| b.is_ascii_alphabetic());
        if !numeric && !word {
            return None;
        }
        let mut params = Vec::new();
        loop {
            rest = rest.trim_start_matches(' ');
            if rest.is_empty() {
                break;
            }
            if let Some(trailing) = rest.strip_prefix(':') {
                params.push(trailing.to_owned());
                break;
            }
            let (param, tail) = rest.split_once(' ').unwrap_or((rest, ""));
            params.push(param.to_owned());
            rest = tail;
        }
        Some(Self {
            prefix,
            command: command.to_owned(),
            params,
        })
    }

    /// The nickname in the prefix, or the server name.
    pub fn sender(&self) -> Option<&str> {
        self.prefix.as_deref()?.split(['!', '@']).next()
    }
}

/// A line to send. It may hold a password, so it has no `Debug`.
pub struct Line(String);

impl Line {
    /// The last parameter may be empty or contain spaces, the others may not.
    pub fn new(command: &str, params: &[&str]) -> Result<Self, InvalidLine> {
        let breaks = |text: &str| text.contains(['\r', '\n', '\0']);
        if breaks(command) || params.iter().any(|param| breaks(param)) {
            return Err(InvalidLine::LineBreak);
        }
        let middle = |text: &str| !text.is_empty() && !text.contains(' ') && !text.starts_with(':');
        let (last, rest) = match params.split_last() {
            Some((last, rest)) => (Some(last), rest),
            None => (None, params),
        };
        if !middle(command) || !rest.iter().all(|param| middle(param)) {
            return Err(InvalidLine::Parameter);
        }
        let mut line = command.to_owned();
        for param in rest {
            line.push(' ');
            line.push_str(param);
        }
        if let Some(last) = last {
            line.push_str(if middle(last) { " " } else { " :" });
            line.push_str(last);
        }
        line.push_str("\r\n");
        if line.len() > 512 {
            return Err(InvalidLine::TooLong);
        }
        Ok(Self(line))
    }

    /// The bytes to write, CRLF included.
    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

/// Why a line cannot be sent. It never quotes the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidLine {
    LineBreak,
    Parameter,
    TooLong,
}

impl fmt::Display for InvalidLine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::LineBreak => "line break or NUL in outgoing text",
            Self::Parameter => "invalid command or parameter",
            Self::TooLong => "line longer than 512 bytes",
        })
    }
}

impl std::error::Error for InvalidLine {}

// Room for 8191 bytes of tags and a 512 byte message.
const MAX_LINE: usize = 8704;

/// Splits a stream into lines, skipping those over 8704 bytes.
pub struct LineReader<R> {
    reader: BufReader<R>,
    partial: Vec<u8>,
    skipping: bool,
}

impl<R: AsyncRead + Unpin> LineReader<R> {
    pub fn new(reader: R) -> Self {
        Self {
            reader: BufReader::new(reader),
            partial: Vec::new(),
            skipping: false,
        }
    }

    /// The next line without its ending, or `None` at the end of the stream. Cancel safe.
    pub async fn next(&mut self) -> io::Result<Option<Vec<u8>>> {
        loop {
            let chunk = self.reader.fill_buf().await?;
            if chunk.is_empty() {
                return Ok(None);
            }
            let newline = chunk.iter().position(|&b| b == b'\n');
            let used = newline.map_or(chunk.len(), |at| at + 1);
            if !self.skipping && self.partial.len() + used <= MAX_LINE {
                self.partial.extend(chunk.iter().take(used));
            } else {
                self.skipping = true;
                self.partial.clear();
            }
            self.reader.consume(used);
            if newline.is_some() && !std::mem::take(&mut self.skipping) {
                let mut line = std::mem::take(&mut self.partial);
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return Ok(Some(line));
            }
        }
    }
}

/// How a network folds the case of nicknames and channel names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CaseMapping {
    Ascii,
    #[default]
    Rfc1459,
    StrictRfc1459,
}

impl CaseMapping {
    /// The mapping announced in `CASEMAPPING`, or `None` if unknown.
    pub fn from_name(name: &str) -> Option<Self> {
        [
            ("ascii", Self::Ascii),
            ("rfc1459", Self::Rfc1459),
            ("strict-rfc1459", Self::StrictRfc1459),
        ]
        .into_iter()
        .find_map(|(known, mapping)| name.eq_ignore_ascii_case(known).then_some(mapping))
    }

    pub fn fold(self, name: &str) -> String {
        name.chars().map(|c| self.fold_char(c)).collect()
    }

    fn fold_char(self, c: char) -> char {
        // The upper case range starts at `A`, its lower case is 32 further.
        let last = match self {
            Self::Ascii => 'Z',
            Self::StrictRfc1459 => ']',
            Self::Rfc1459 => '^',
        };
        if ('A'..=last).contains(&c) {
            char::from(c as u8 + 32)
        } else {
            c
        }
    }
}

/// Compares nicknames or channel names with the RFC 1459 case mapping.
pub fn same_name(a: &str, b: &str) -> bool {
    let fold = |c| CaseMapping::Rfc1459.fold_char(c);
    a.chars().map(fold).eq(b.chars().map(fold))
}
