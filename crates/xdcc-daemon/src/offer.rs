//! The file a bot offers to send: `DCC SEND`.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

const PREFIX: &str = "\u{1}DCC SEND ";
/// Below it, a bot could make us contact a mail or SSH server.
const LOWEST_PORT: u16 = 1024;
const NAME_LIMIT: usize = 200;

#[derive(Debug, PartialEq, Eq)]
pub struct Offer {
    /// As the bot wrote it: see [`safe_name`].
    pub file_name: String,
    pub address: IpAddr,
    pub port: u16,
    pub size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfferError {
    Malformed,
    /// The bot wants us to listen.
    Passive,
    Port,
    Address,
}

impl Offer {
    /// `None` when the message is not a `DCC SEND`.
    pub fn parse(text: &str, allow_private: bool) -> Option<Result<Self, OfferError>> {
        let rest = ctcp(text, PREFIX)?;
        Some(Self::read(rest, allow_private))
    }

    fn read(text: &str, allow_private: bool) -> Result<Self, OfferError> {
        let [file_name, address, port, size] = fields(text)?;
        let address = match address.parse::<u32>() {
            Ok(number) => IpAddr::from(Ipv4Addr::from(number)),
            Err(_) => address.parse().map_err(|_| OfferError::Malformed)?,
        }
        .to_canonical();
        let port: u64 = port.parse().map_err(|_| OfferError::Malformed)?;
        if port == 0 {
            return Err(OfferError::Passive);
        }
        let port = u16::try_from(port)
            .ok()
            .filter(|&port| port >= LOWEST_PORT)
            .ok_or(OfferError::Port)?;
        // 0 often means unknown.
        let size = size.parse().ok().filter(|&size| size > 0);
        let size = size.ok_or(OfferError::Malformed)?;
        if !allow_private && !is_public(address) {
            return Err(OfferError::Address);
        }
        Ok(Self {
            file_name: file_name.to_owned(),
            address,
            port,
            size,
        })
    }
}

/// What follows `prefix` in a CTCP message.
fn ctcp<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let (head, rest) = text.split_at_checked(prefix.len())?;
    let rest = rest.strip_suffix('\u{1}').unwrap_or(rest);
    head.eq_ignore_ascii_case(prefix).then_some(rest)
}

/// The port and position of a `DCC ACCEPT`. Bots differ on the file name, so it is ignored.
pub fn parse_accept(text: &str) -> Option<(u16, u64)> {
    let rest = ctcp(text, "\u{1}DCC ACCEPT ")?.trim_end();
    let (port, position) = if let Some(quoted) = rest.strip_prefix('"') {
        quoted.rsplit_once("\" ")?.1.split_once(' ')?
    } else {
        match rest.rsplitn(4, ' ').collect::<Vec<_>>()[..] {
            // Passive, with a token at the end.
            [_, _, "0", _] => return None,
            [position, port, _] | [position, port, _, _] => (port, position),
            _ => return None,
        }
    };
    Some((port.parse().ok()?, position.parse().ok()?))
}

/// The name, address, port and size. A passive offer adds a token after them.
fn fields(text: &str) -> Result<[&str; 4], OfferError> {
    if let Some(quoted) = text.strip_prefix('"') {
        let (name, rest) = quoted.rsplit_once("\" ").ok_or(OfferError::Malformed)?;
        return match rest.split_ascii_whitespace().collect::<Vec<_>>()[..] {
            [_, "0", _, _] => Err(OfferError::Passive),
            [address, port, size] => Ok([name, address, port, size]),
            _ => Err(OfferError::Malformed),
        };
    }
    // Read from the right, as the name may hold spaces.
    let text = text.trim_end();
    if let [_, _, "0", _, _] = text.rsplitn(5, ' ').collect::<Vec<_>>()[..] {
        return Err(OfferError::Passive);
    }
    match text.rsplitn(4, ' ').collect::<Vec<_>>()[..] {
        [size, port, address, name] => Ok([name, address, port, size]),
        _ => Err(OfferError::Malformed),
    }
}

/// Whether the address belongs to the public internet.
pub fn is_public(address: IpAddr) -> bool {
    match address.to_canonical() {
        IpAddr::V4(address) => public_v4(address),
        IpAddr::V6(address) => public_v6(address),
    }
}

fn public_v4(address: Ipv4Addr) -> bool {
    !matches!(
        address.octets(),
        [0 | 10 | 127 | 224.., ..]
            | [100, 64..=127, ..]
            | [169, 254, ..]
            | [172, 16..=31, ..]
            | [192, 0, 0 | 2, _]
            | [192, 88, 99, _]
            | [192, 168, ..]
            | [198, 18 | 19, ..]
            | [198, 51, 100, _]
            | [203, 0, 113, _]
    )
}

// An allow list: global unicast, without its special blocks.
fn public_v6(address: Ipv6Addr) -> bool {
    let [first, second, ..] = address.segments();
    matches!(first, 0x2000..=0x3fff)
        && !matches!(
            (first, second),
            (0x2001, ..=0x01ff | 0x0db8) | (0x2002, _) | (0x3fff, ..=0x0fff)
        )
}

/// A base name safe to use in a header or as a file, or `None` when nothing is left.
pub fn safe_name(name: &str) -> Option<String> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let mut safe: String = base
        .chars()
        .filter(|&c| !c.is_control() && !is_bidi(c))
        .map(|c| if "<>:\"|?*".contains(c) { '_' } else { c })
        .collect();
    let trimmed = |c| c == ' ' || c == '.';
    safe = safe.trim_matches(trimmed).to_owned();
    safe.truncate(safe.floor_char_boundary(NAME_LIMIT));
    let safe = safe.trim_end_matches(trimmed);
    (!safe.is_empty()).then(|| safe.to_owned())
}

fn is_bidi(c: char) -> bool {
    matches!(
        c,
        '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
}
