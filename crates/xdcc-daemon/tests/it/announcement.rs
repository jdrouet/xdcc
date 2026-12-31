use xdcc_daemon::announcement::Announcement;

#[test]
fn reads_announcements() {
    let cases: &[(&str, u32, &str, u64)] = &[
        (
            "\x02#201\x02  21x [ 18G] Some.File.2024.1080p-GROUP.tar",
            201,
            "Some.File.2024.1080p-GROUP.tar",
            19_327_352_832,
        ),
        (
            "\x02#76 \x02   4x [2.8G] Other.File.S01E02.720p-GROUP.mkv",
            76,
            "Other.File.S01E02.720p-GROUP.mkv",
            3_006_477_107,
        ),
        (
            "\x02#1042\x02   5x [994M] Third.File-GROUP.mkv",
            1042,
            "Third.File-GROUP.mkv",
            1_042_284_544,
        ),
        (
            "\x02#12 \x02  30x [ 45M] \x02Highlighted.File-GROUP.tar\x0f",
            12,
            "Highlighted.File-GROUP.tar",
            47_185_920,
        ),
        ("#1 0x [1K] \x0304Red.File\x03.mkv", 1, "Red.File.mkv", 1024),
        ("\x0312#2 1x [1k] a.mkv", 2, "a.mkv", 1024),
        ("\x0304,12#3\x03 1x [1t] a.mkv", 3, "a.mkv", 1 << 40),
        ("\x04FF0000,00ff00#4 1x [1M] a.mkv", 4, "a.mkv", 1 << 20),
        ("#5 1x [1M] \x0304,a.mkv", 5, ",a.mkv", 1 << 20),
        ("#6 1x [1M] caf\u{fffd}.mkv", 6, "caf\u{fffd}.mkv", 1 << 20),
        (
            "  #4294967295 1234567x [0.5G]  A file  name.mkv  ",
            u32::MAX,
            "A file  name.mkv",
            1 << 29,
        ),
        (
            "#7 1x [1M] a\x1fb\x16c\x1dd\x7fe\u{9b}f.mkv",
            7,
            "abcdef.mkv",
            1 << 20,
        ),
        ("#7 1x [8388607T] a.mkv", 7, "a.mkv", 8_388_607 << 40),
    ];

    for &(text, number, file_name, size) in cases {
        let announcement = Announcement::parse(text).unwrap();
        assert_eq!(announcement.number.get(), number, "{text:?}");
        assert_eq!(announcement.file_name, file_name, "{text:?}");
        assert_eq!(announcement.approximate_size, size, "{text:?}");
    }
}

#[test]
fn ignores_other_messages() {
    let huge = format!("#1 1x [{}G] a.mkv", "9".repeat(400));
    let cases = [
        "hello everyone",
        "",
        "#",
        "#made-up is a nice channel",
        "#0 1x [1M] a.mkv",
        "#99999999999 1x [1M] a.mkv",
        "#+5 1x [1M] a.mkv",
        "#1x [1M] a.mkv",
        "#1 [1M] a.mkv",
        "#1 +1x [1M] a.mkv",
        "#1 1x a.mkv",
        "#1 1x [inf] a.mkv",
        "#1 1x [infG] a.mkv",
        "#1 1x [+5G] a.mkv",
        "#1 1x [1e9G] a.mkv",
        "#1 1x [1.2.3G] a.mkv",
        "#1 1x [.G] a.mkv",
        "#1 1x [9000000000T] a.mkv",
        "#7 1x [8388608T] a.mkv",
        huge.as_str(),
        "#1 1x [12] a.mkv",
        "#1 1x [] a.mkv",
        "#1 1x [1\u{e9}] a.mkv",
        "#1 1x [1M a.mkv",
        "#1 1x [1M]a.mkv",
        "#1 1x [1M] \x02 \x0304,12 \x0f",
        "#1 1x [1M] \x03",
        "#1 1x [1M] \x0304,0",
        "#1 1x [1M] \x04",
        "#1 1x [\x0304",
        "\x04FF",
        "\x01ACTION #1 1x [1M] a.mkv\x01",
    ];

    for text in cases {
        assert_eq!(Announcement::parse(text), None, "{text:?}");
    }
}
