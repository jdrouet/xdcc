//! The line a bot posts in a channel to offer a pack.

use std::num::NonZeroU32;

/// The number to ask a bot for a pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackNumber(NonZeroU32);

impl PackNumber {
    /// `None` for 0, which no bot announces.
    pub fn new(number: u32) -> Option<Self> {
        NonZeroU32::new(number).map(Self)
    }

    pub fn get(self) -> u32 {
        self.0.get()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Announcement {
    pub number: PackNumber,
    pub file_name: String,
    /// In bytes. Bots announce rounded sizes.
    pub approximate_size: u64,
}

impl Announcement {
    /// Returns `None` for anything but an announcement.
    pub fn parse(text: &str) -> Option<Self> {
        let text = strip_codes(text);
        let (number, rest) = text.trim().strip_prefix('#')?.split_once(' ')?;
        if !is_digits(number) {
            return None;
        }
        let number = PackNumber(number.parse().ok()?);
        let (count, rest) = rest.trim_start_matches(' ').split_once('x')?;
        if !is_digits(count) {
            return None;
        }
        let (size, rest) = skip_spaces(rest)?.strip_prefix('[')?.split_once(']')?;
        let approximate_size = parse_size(size.trim_start_matches(' '))?;
        let file_name = skip_spaces(rest)?.trim();
        if file_name.is_empty() {
            return None;
        }
        Some(Self {
            number,
            file_name: file_name.to_owned(),
            approximate_size,
        })
    }
}

/// Requires at least one space.
fn skip_spaces(text: &str) -> Option<&str> {
    Some(text.strip_prefix(' ')?.trim_start_matches(' '))
}

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// A size such as `2.8G`, in powers of 1024.
fn parse_size(text: &str) -> Option<u64> {
    let mut chars = text.chars();
    let shift = match chars.next_back()?.to_ascii_uppercase() {
        'K' => 10,
        'M' => 20,
        'G' => 30,
        'T' => 40,
        _ => return None,
    };
    let number = chars.as_str();
    let (whole, fraction) = number.split_once('.').unwrap_or((number, "0"));
    if !is_digits(whole) || !is_digits(fraction) {
        return None;
    }
    let bytes = number.parse::<f64>().ok()? * (1u64 << shift) as f64;
    (bytes < i64::MAX as f64).then_some(bytes as u64)
}

/// Removes colour codes with their colours, then every control character.
pub(crate) fn strip_codes(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\x03' => chars = skip_colors(chars.as_str(), 1, 2, u8::is_ascii_digit).chars(),
            '\x04' => chars = skip_colors(chars.as_str(), 6, 6, u8::is_ascii_hexdigit).chars(),
            c if c.is_control() => {}
            c => plain.push(c),
        }
    }
    plain
}

/// Skips a foreground colour, then a comma and a background colour if both are there.
fn skip_colors(text: &str, min: usize, max: usize, is_digit: fn(&u8) -> bool) -> &str {
    let Some(rest) = skip_color(text, min, max, is_digit) else {
        return text;
    };
    rest.strip_prefix(',')
        .and_then(|background| skip_color(background, min, max, is_digit))
        .unwrap_or(rest)
}

fn skip_color(text: &str, min: usize, max: usize, is_digit: fn(&u8) -> bool) -> Option<&str> {
    let length = text.bytes().take(max).take_while(is_digit).count();
    text.get(length..).filter(|_| length >= min)
}
