use std::net::IpAddr;

use xdcc_daemon::offer::{Offer, OfferError, is_public, parse_accept, safe_name};

/// 203.0.114.10, a public address, as a number.
const PUBLIC: &str = "3405804042";

fn parse(fields: &str) -> Result<Offer, OfferError> {
    Offer::parse(&format!("\u{1}DCC SEND {fields}\u{1}"), false).unwrap()
}

fn offer(file_name: &str, address: &str, port: u16, size: u64) -> Offer {
    Offer {
        file_name: file_name.to_owned(),
        address: address.parse().unwrap(),
        port,
        size,
    }
}

#[test]
fn reads_offers() {
    let cases = [
        (
            format!("file.mkv {PUBLIC} 5000 12"),
            offer("file.mkv", "203.0.114.10", 5000, 12),
        ),
        (
            format!("a made up  file.mkv {PUBLIC} 1024 12"),
            offer("a made up  file.mkv", "203.0.114.10", 1024, 12),
        ),
        (
            format!("\"a \"quoted\" file.mkv\" {PUBLIC} 65535 5000000000"),
            offer(
                "a \"quoted\" file.mkv",
                "203.0.114.10",
                65535,
                5_000_000_000,
            ),
        ),
        (
            format!("\"x\" 0 1\" {PUBLIC} 5000 12"),
            offer("x\" 0 1", "203.0.114.10", 5000, 12),
        ),
        (
            "file.mkv 203.0.114.10 5000 12".to_owned(),
            offer("file.mkv", "203.0.114.10", 5000, 12),
        ),
        (
            "file.mkv 2a00::1 5000 12".to_owned(),
            offer("file.mkv", "2a00::1", 5000, 12),
        ),
        (
            "file.mkv ::ffff:203.0.114.10 5000 12".to_owned(),
            offer("file.mkv", "203.0.114.10", 5000, 12),
        ),
    ];
    for (fields, expected) in cases {
        assert_eq!(parse(&fields), Ok(expected), "{fields}");
    }
}

#[test]
fn reads_any_case_without_the_closing_mark_and_lossy_names() {
    let bytes = [
        b"\x01dcc Send caf\xff.mkv ".as_slice(),
        PUBLIC.as_bytes(),
        b" 5000 12",
    ]
    .concat();
    let text = String::from_utf8_lossy(&bytes);

    let parsed = Offer::parse(&text, false).unwrap();

    assert_eq!(
        parsed,
        Ok(offer("caf\u{fffd}.mkv", "203.0.114.10", 5000, 12))
    );
}

#[test]
fn ignores_what_is_not_an_offer() {
    for text in [
        "",
        "hello",
        "\u{1}VERSION\u{1}",
        "\u{1}DCC SEND\u{1}",
        "\u{1}DCC CHAT chat 1 5000\u{1}",
        "DCC SEND file 1 5000 12",
        "\u{1}DCC SEN\u{e9}\u{e9}\u{e9}",
    ] {
        assert_eq!(Offer::parse(text, false), None, "{text:?}");
    }
}

#[test]
fn refuses_bad_offers() {
    use OfferError::{Address, Malformed, Passive, Port};
    let cases = [
        (String::new(), Malformed),
        ("file.mkv".to_owned(), Malformed),
        (format!("file.mkv {PUBLIC} 5000"), Malformed),
        (format!("a file.mkv {PUBLIC} 5000"), Malformed),
        (format!("\"file.mkv\" {PUBLIC} 5000"), Malformed),
        (format!("\"file.mkv {PUBLIC} 5000 12"), Malformed),
        (format!("\"file.mkv\" {PUBLIC} 5000 12 7"), Malformed),
        (format!("file.mkv {PUBLIC} 5000 0"), Malformed),
        (format!("file.mkv {PUBLIC} 5000 -1"), Malformed),
        (
            format!("file.mkv {PUBLIC} 5000 18446744073709551616"),
            Malformed,
        ),
        (format!("file.mkv {PUBLIC} port 12"), Malformed),
        ("file.mkv nowhere 5000 12".to_owned(), Malformed),
        ("file.mkv 4294967296 5000 12".to_owned(), Malformed),
        (format!("file.mkv {PUBLIC} 0 12"), Passive),
        (format!("file.mkv {PUBLIC} 0 12 34"), Passive),
        (format!("a file.mkv {PUBLIC} 0 12 34"), Passive),
        (format!("\"file.mkv\" {PUBLIC} 0 12"), Passive),
        (format!("\"file.mkv\" {PUBLIC} 0 12 34"), Passive),
        (format!("file.mkv {PUBLIC} 80 12"), Port),
        (format!("file.mkv {PUBLIC} 1023 12"), Port),
        (format!("file.mkv {PUBLIC} 65536 12"), Port),
        ("file.mkv 2130706433 5000 12".to_owned(), Address),
        ("file.mkv ::1 5000 12".to_owned(), Address),
        ("file.mkv ::ffff:10.0.0.1 5000 12".to_owned(), Address),
    ];
    for (fields, expected) in cases {
        assert_eq!(parse(&fields), Err(expected), "{fields}");
    }
}

#[test]
fn allows_private_addresses_but_not_low_ports() {
    let parse = |fields: &str| Offer::parse(&format!("\u{1}DCC SEND {fields}"), true).unwrap();

    assert_eq!(
        parse("f 2130706433 5000 1"),
        Ok(offer("f", "127.0.0.1", 5000, 1))
    );
    assert_eq!(parse("f 2130706433 22 1"), Err(OfferError::Port));
}

#[test]
fn tells_public_addresses_apart() {
    // The first and last address of each refused range.
    let refused = [
        ("0.0.0.0", "0.255.255.255"),
        ("10.0.0.0", "10.255.255.255"),
        ("100.64.0.0", "100.127.255.255"),
        ("127.0.0.0", "127.255.255.255"),
        ("169.254.0.0", "169.254.255.255"),
        ("172.16.0.0", "172.31.255.255"),
        ("192.0.0.0", "192.0.0.255"),
        ("192.0.2.0", "192.0.2.255"),
        ("192.88.99.0", "192.88.99.255"),
        ("192.168.0.0", "192.168.255.255"),
        ("198.18.0.0", "198.19.255.255"),
        ("198.51.100.0", "198.51.100.255"),
        ("203.0.113.0", "203.0.113.255"),
        ("224.0.0.0", "255.255.255.255"),
        // Outside 2000::/3: unspecified, loopback, NAT64, ULA, link-local, multicast.
        ("::", "1fff:ffff:ffff:ffff:ffff:ffff:ffff:ffff"),
        ("::1", "64:ff9b::a00:1"),
        ("4000::", "ffff::"),
        ("fc00::1", "fdff::1"),
        ("fe80::1", "ff02::1"),
        ("2001::", "2001:1ff:ffff:ffff:ffff:ffff:ffff:ffff"),
        ("2001:db8::", "2001:db8:ffff:ffff:ffff:ffff:ffff:ffff"),
        ("2002::", "2002:ffff:ffff:ffff:ffff:ffff:ffff:ffff"),
        ("3fff::", "3fff:fff:ffff:ffff:ffff:ffff:ffff:ffff"),
        ("::ffff:127.0.0.1", "::ffff:192.168.0.1"),
    ];
    // The neighbours of those ranges.
    let public = [
        "1.0.0.0",
        "9.255.255.255",
        "11.0.0.0",
        "100.63.255.255",
        "100.128.0.0",
        "126.255.255.255",
        "128.0.0.0",
        "169.253.255.255",
        "169.255.0.0",
        "172.15.255.255",
        "172.32.0.0",
        "191.255.255.255",
        "192.0.1.0",
        "192.0.1.255",
        "192.0.3.0",
        "192.88.98.255",
        "192.88.100.0",
        "192.167.255.255",
        "192.169.0.0",
        "198.17.255.255",
        "198.20.0.0",
        "198.51.99.255",
        "198.51.101.0",
        "203.0.112.255",
        "203.0.114.0",
        "223.255.255.255",
        "2000::",
        "2001:200::",
        "2001:db7:ffff:ffff:ffff:ffff:ffff:ffff",
        "2001:db9::",
        "2003::",
        "3ffe:ffff::",
        "3fff:1000::",
        "3fff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
        "::ffff:1.1.1.1",
    ];
    let check = |address: &str, expected: bool| {
        let parsed: IpAddr = address.parse().unwrap();
        assert_eq!(is_public(parsed), expected, "{address}");
    };
    for (first, last) in refused {
        check(first, false);
        check(last, false);
    }
    for address in public {
        check(address, true);
    }
}

#[test]
fn keeps_only_a_safe_base_name() {
    let cases = [
        ("file.mkv", Some("file.mkv")),
        ("../../etc/passwd", Some("passwd")),
        ("C:\\made\\up.exe", Some("up.exe")),
        ("C:up.exe", Some("C_up.exe")),
        ("a\r\nSet-Cookie: x", Some("aSet-Cookie_ x")),
        ("a\0\u{7f}\u{85}b", Some("ab")),
        ("<a>|\"b\"?*", Some("_a___b___")),
        ("gpj.\u{202e}exe\u{2066}\u{200f}", Some("gpj.exe")),
        (" ..hidden. . ", Some("hidden")),
        ("", None),
        ("..", None),
        (" . . ", None),
        ("dir/", None),
        ("\u{202e}\r\n", None),
    ];
    for (name, expected) in cases {
        assert_eq!(safe_name(name).as_deref(), expected, "{name:?}");
    }
}

#[test]
fn cuts_long_names_between_characters() {
    let accents = "\u{e9}".repeat(150);
    assert_eq!(safe_name(&accents), Some("\u{e9}".repeat(100)));
    let odd = format!("a{accents}");
    assert_eq!(safe_name(&odd), Some(format!("a{}", "\u{e9}".repeat(99))));
    let dot_at_the_cut = format!("{}. tail", "a".repeat(198));
    assert_eq!(safe_name(&dot_at_the_cut), Some("a".repeat(198)));
}

#[test]
fn reads_the_port_and_position_of_an_accept() {
    let cases = [
        ("file.ext 5000 100", Some((5000, 100))),
        ("a made up file.mkv 5000 100", Some((5000, 100))),
        ("\"a \"made up\" file.mkv\" 5000 100", Some((5000, 100))),
        ("file.ext 5000 5000000000", Some((5000, 5_000_000_000))),
        // Passive.
        ("file.ext 0 100 7", None),
        ("file.ext 0 5000 100", None),
        ("\"file.ext\" 5000 100 7", None),
        ("file.ext 5000", None),
        ("5000 100", None),
        ("file.ext 65536 100", None),
        ("file.ext 5000 -1", None),
        ("file.ext port 100", None),
        ("", None),
    ];
    for (fields, expected) in cases {
        let text = format!("\u{1}DCC ACCEPT {fields}\u{1}");
        assert_eq!(parse_accept(&text), expected, "{fields}");
    }
    assert_eq!(parse_accept("\u{1}dcc accept f 5000 1"), Some((5000, 1)));
    assert_eq!(parse_accept("DCC ACCEPT f 5000 1"), None);
    assert_eq!(parse_accept("\u{1}DCC SEND f 5000 1\u{1}"), None);
}
