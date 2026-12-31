use tokio::io::{AsyncReadExt, AsyncWriteExt};
use xdcc_daemon::irc::{CaseMapping, InvalidLine, Line, LineReader, Message, same_name};

// Line, prefix, command, parameters.
type Case = (
    &'static [u8],
    Option<&'static str>,
    &'static str,
    &'static [&'static str],
);

#[test]
fn parses_real_looking_lines() {
    let bot = Some("PackBot!pack@host.example");
    let cases: &[Case] = &[
        (b"PING :irc.example", None, "PING", &["irc.example"]),
        (
            b":irc.example 001 finder :Welcome to the network\r\n",
            Some("irc.example"),
            "001",
            &["finder", "Welcome to the network"],
        ),
        (
            b":PackBot!pack@host.example PRIVMSG #made-up :\x02#1\x02 \x0304 5x [1.2G] some.file.mkv",
            bot,
            "PRIVMSG",
            &["#made-up", "\x02#1\x02 \x0304 5x [1.2G] some.file.mkv"],
        ),
        (
            b"@time=2026-01-01T00:00:00Z;x=y :PackBot!pack@host.example JOIN #made-up",
            bot,
            "JOIN",
            &["#made-up"],
        ),
        (
            b":PackBot!pack@host.example PRIVMSG #made-up :caf\xe9.mkv",
            bot,
            "PRIVMSG",
            &["#made-up", "caf\u{fffd}.mkv"],
        ),
        (b"PRIVMSG #made-up :a\rb", None, "PRIVMSG", &["#made-up", "a\rb"]),
        (
            b":irc.example   MODE   finder   +i  ",
            Some("irc.example"),
            "MODE",
            &["finder", "+i"],
        ),
        (b"TOPIC #made-up :", None, "TOPIC", &["#made-up", ""]),
        (b"AWAY", None, "AWAY", &[]),
    ];

    for &(line, prefix, command, params) in cases {
        let message = Message::parse(line).unwrap();
        assert_eq!(message.prefix.as_deref(), prefix, "{line:?}");
        assert_eq!(message.command, command, "{line:?}");
        assert_eq!(message.params, params, "{line:?}");
    }

    let sender = |line: &[u8]| Message::parse(line).unwrap().sender().map(str::to_owned);
    assert_eq!(
        sender(b":PackBot!pack@host.example QUIT").unwrap(),
        "PackBot"
    );
    assert_eq!(sender(b":irc.example NOTICE * :hi").unwrap(), "irc.example");
    assert_eq!(sender(b"PING x"), None);
}

#[test]
fn ignores_malformed_lines() {
    let lines: &[&[u8]] = &[
        b"",
        b"\r\n",
        b"   ",
        b":",
        b":irc.example",
        b": PING x",
        b"@a=b",
        b"@a=b ",
        b"12 finder",
        b"1234 finder",
        b"\x00\xff\xfe",
        b" PING x",
        b"PING :x\0y",
        b":bot\0!u@host.example PING x",
    ];

    for line in lines {
        assert_eq!(Message::parse(line), None, "{line:?}");
    }
}

fn line(command: &str, params: &[&str]) -> Result<String, InvalidLine> {
    Line::new(command, params).map(|line| String::from_utf8(line.as_bytes().to_vec()).unwrap())
}

#[test]
fn refuses_line_breaks_and_nul() {
    for bad in ["a\rb", "a\nb", "a\0b"] {
        assert_eq!(line(bad, &[]), Err(InvalidLine::LineBreak));
        assert_eq!(line("JOIN", &[bad, "key"]), Err(InvalidLine::LineBreak));
        assert_eq!(line("PASS", &[bad]), Err(InvalidLine::LineBreak));
    }
    for bad in ["", "a b", ":a"] {
        assert_eq!(line("JOIN", &[bad, "key"]), Err(InvalidLine::Parameter));
        assert_eq!(line(bad, &[]), Err(InvalidLine::Parameter));
    }

    assert_eq!(line("QUIT", &[]).unwrap(), "QUIT\r\n");
    assert_eq!(
        line("JOIN", &["#made-up", "a:b"]).unwrap(),
        "JOIN #made-up a:b\r\n"
    );
    assert_eq!(line("PASS", &[""]).unwrap(), "PASS :\r\n");
    assert_eq!(line("PASS", &[":x"]).unwrap(), "PASS ::x\r\n");
    assert_eq!(
        line("USER", &["finder", "0", "*", "a finder"]).unwrap(),
        "USER finder 0 * :a finder\r\n"
    );
}

#[test]
fn refuses_lines_over_512_bytes() {
    // "PONG " and CRLF take 7 bytes.
    assert_eq!(line("PONG", &[&"x".repeat(505)]).unwrap().len(), 512);
    assert_eq!(line("PONG", &[&"x".repeat(506)]), Err(InvalidLine::TooLong));
}

#[tokio::test]
async fn reads_lines_split_across_packets() {
    let packets = (&b"PING :a"[..])
        .chain(&b"bc\r"[..])
        .chain(&b"\nPING :d\n\r\nPI"[..]);
    let mut lines = LineReader::new(packets);

    assert_eq!(lines.next().await.unwrap().unwrap(), b"PING :abc");
    assert_eq!(lines.next().await.unwrap().unwrap(), b"PING :d");
    assert_eq!(lines.next().await.unwrap().unwrap(), b"");
    assert_eq!(lines.next().await.unwrap(), None);
}

#[tokio::test]
async fn skips_an_oversized_line_and_keeps_the_next() {
    let longest = vec![b'a'; 8702];
    let mut input = longest.clone();
    input.extend(b"\r\n");
    input.extend(vec![b'b'; 8703]);
    input.extend(b"\r\n");
    input.extend(vec![b'c'; 100_000]);
    input.extend(b"\nPING x\r\n");
    let mut lines = LineReader::new(&input[..]);

    assert_eq!(lines.next().await.unwrap().unwrap(), longest);
    assert_eq!(lines.next().await.unwrap().unwrap(), b"PING x");
    assert_eq!(lines.next().await.unwrap(), None);
}

#[tokio::test]
async fn keeps_a_partial_line_when_cancelled() {
    let (mut server, client) = tokio::io::duplex(64);
    let mut lines = LineReader::new(client);
    server.write_all(b"PING :ha").await.unwrap();

    tokio::select! {
        biased;
        line = lines.next() => panic!("unfinished line returned: {line:?}"),
        () = std::future::ready(()) => {}
    }
    server.write_all(b"lf\r\n").await.unwrap();

    assert_eq!(lines.next().await.unwrap().unwrap(), b"PING :half");
}

#[test]
fn compares_names_like_irc() {
    assert!(same_name("#Made-Up", "#made-up"));
    assert!(same_name("Bot[1]\\^", "bot{1}|~"));
    assert!(!same_name("#made-up", "#made-up2"));
    assert!(!same_name("a_", "a\u{7f}"));
    assert!(!same_name("@", "`"));
}

#[test]
fn folds_names_by_case_mapping() {
    use CaseMapping::{Ascii, Rfc1459, StrictRfc1459};

    // Name, then its fold with ascii, rfc1459 and strict-rfc1459.
    let cases = [
        ("#Made-UP", "#made-up", "#made-up", "#made-up"),
        ("Bot[1]\\", "bot[1]\\", "bot{1}|", "bot{1}|"),
        ("a^b", "a^b", "a~b", "a^b"),
        ("@_`{|}~", "@_`{|}~", "@_`{|}~", "@_`{|}~"),
        ("ÉLODIE", "Élodie", "Élodie", "Élodie"),
    ];
    for (name, ascii, rfc1459, strict) in cases {
        assert_eq!(Ascii.fold(name), ascii, "{name}");
        assert_eq!(Rfc1459.fold(name), rfc1459, "{name}");
        assert_eq!(StrictRfc1459.fold(name), strict, "{name}");
    }

    let names = [
        ("ascii", Some(Ascii)),
        ("RFC1459", Some(Rfc1459)),
        ("Strict-Rfc1459", Some(StrictRfc1459)),
        ("rfc7613", None),
        ("", None),
    ];
    for (name, mapping) in names {
        assert_eq!(CaseMapping::from_name(name), mapping, "{name:?}");
    }
    assert_eq!(CaseMapping::default(), Rfc1459);
}
