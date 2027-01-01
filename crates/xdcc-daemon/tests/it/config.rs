use std::fs;

use xdcc_daemon::config::{Config, ConfigError};

use crate::temp_dir;

fn file(dir: &std::path::Path, name: &str, content: &str) -> String {
    let path = dir.join(name);
    fs::write(&path, content).unwrap();
    path.to_str().unwrap().to_owned()
}

fn load(dir: &std::path::Path, content: &str) -> Result<Config, ConfigError> {
    Config::load(file(dir, "xdcc.toml", content).as_ref())
}

/// A valid network, with more keys for the network and for its channel.
fn network(extra: &str, channel: &str) -> String {
    format!(
        "[networks.alpha]\nhost = \"irc.example\"\nnickname = \"finder\"\n{extra}\n\
         [[networks.alpha.channels]]\nname = \"#made-up\"\n{channel}\n"
    )
}

#[test]
fn loads_two_networks_with_defaults() {
    let dir = temp_dir("config", "defaults");
    let content = network("", "")
        + "[networks.beta]\nhost = \"127.0.0.1\"\nnickname = \"[finder]-2\"\ntls = false\n\
           [[networks.beta.channels]]\nname = \"&one\"\n\
           [[networks.beta.channels]]\nname = \"#two\"\n";

    let config = load(&dir, &content).unwrap();

    let [alpha, beta] = config.networks.as_slice() else {
        panic!("{config:?}");
    };
    assert_eq!(
        (alpha.name.as_str(), alpha.host.as_str(), alpha.port),
        ("alpha", "irc.example", 6697)
    );
    assert_eq!(alpha.nickname, "finder");
    assert!(!alpha.tls.as_ref().unwrap().is_empty());
    assert!(alpha.password.is_none());
    assert_eq!(alpha.channels[0].name, "#made-up");
    assert!(alpha.channels[0].key.is_none());
    assert_eq!((beta.name.as_str(), beta.port), ("beta", 6667));
    assert!(beta.tls.is_none());
    let channels: Vec<_> = beta.channels.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(channels, ["&one", "#two"]);
}

#[test]
fn reads_where_to_keep_the_packs() {
    let dir = temp_dir("config", "database");

    let config = load(&dir, &network("", "")).unwrap();
    assert_eq!(config.database, std::path::Path::new("xdcc.db"));

    let content = "database = \"made-up/packs.db\"\n".to_owned() + &network("", "");
    let config = load(&dir, &content).unwrap();
    assert_eq!(config.database, std::path::Path::new("made-up/packs.db"));
}

#[test]
fn reads_whether_private_addresses_are_allowed() {
    let dir = temp_dir("config", "private-addresses");

    let config = load(&dir, &network("", "")).unwrap();
    assert!(!config.networks[0].allow_private_addresses);

    let content = network("allow_private_addresses = true", "");
    let config = load(&dir, &content).unwrap();
    assert!(config.networks[0].allow_private_addresses);
}

/// A valid network with an account table holding `account`.
fn with_account(extra: &str, account: &str) -> String {
    network(extra, "") + &format!("[networks.alpha.account]\n{account}\n")
}

#[test]
fn loads_an_account() {
    let dir = temp_dir("config", "account");
    let password = file(&dir, "password", "pass word\n");
    let account = format!("name = \"finder\"\npassword_file = {password:?}");

    for content in [
        with_account("", &account),
        with_account("tls = false", &format!("{account}\nallow_plaintext = true")),
    ] {
        let config = load(&dir, &content).unwrap();

        let account = config.networks[0].account.as_ref().unwrap();
        assert_eq!(account.name, "finder");
        assert_eq!(account.password.expose(), "pass word");
        assert!(account.nickserv.is_none());
    }

    let password = file(&dir, "nickserv", "sesame\n");
    let account = format!("name = \"finder\"\npassword_file = {password:?}");
    let nickserv = "[networks.alpha.account.nickserv]\n\
                    address = \"NickServ@services.host\"\nprefix = \"nickserv!u@host.example\"";
    let config = load(&dir, &with_account("", &format!("{account}\n{nickserv}"))).unwrap();

    let account = config.networks[0].account.as_ref().unwrap();
    let nickserv = account.nickserv.as_ref().unwrap();
    assert_eq!(nickserv.address, "NickServ@services.host");
    assert_eq!(nickserv.prefix, "nickserv!u@host.example");
}

#[test]
fn names_the_problem() {
    let dir = temp_dir("config", "problems");
    let empty = file(&dir, "empty", "\n");
    let spaced = file(&dir, "spaced", "a b\n");
    let text = file(&dir, "text.pem", "not a certificate\n");
    let broken = file(
        &dir,
        "broken.pem",
        "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n",
    );
    let missing = dir.join("missing").to_str().unwrap().to_owned();
    let top = |extra: &str| network(extra, "");
    let password = file(&dir, "password", "sesame\n");
    let source = format!("password_file = {password:?}");
    let account = |extra: &str| with_account("", &format!("name = \"finder\"\n{extra}"));
    let named = |name: &str| with_account("", &format!("name = {name}\n{source}"));
    let with = |key: &str, value: &str| {
        network("", "")
            .lines()
            .map(|line| match line.starts_with(key) {
                true => format!("{key} = {value}\n"),
                false => format!("{line}\n"),
            })
            .collect::<String>()
    };

    let long = file(&dir, "long", &"x".repeat(500));
    let nickserv = |password: &str, keys: &str| {
        with_account(
            "",
            &format!(
                "name = \"finder\"\npassword_file = {password:?}\n\
                 [networks.alpha.account.nickserv]\n{keys}"
            ),
        )
    };
    let good_address = "address = \"NickServ@services.host\"";
    let good_prefix = "prefix = \"NickServ!u@host\"";
    let address =
        |value: &str| nickserv(&password, &format!("address = \"{value}\"\n{good_prefix}"));
    let prefix =
        |value: &str| nickserv(&password, &format!("{good_address}\nprefix = \"{value}\""));
    let both = format!("{good_address}\n{good_prefix}");

    let mut cases = vec![
        (String::new(), "networks: no network configured"),
        (
            "[networks.alpha]\nhost = \"irc.example\"\nnickname = \"finder\"\n".to_owned(),
            "networks.alpha.channels: no channel configured",
        ),
        (
            top(&format!("password_env = \"A\"\npassword_file = {empty:?}")),
            "networks.alpha.password: both networks.alpha.password_env and \
             networks.alpha.password_file are set",
        ),
        (
            network("", &format!("key_env = \"A\"\nkey_file = {empty:?}")),
            "networks.alpha.channels[0].key: both networks.alpha.channels[0].key_env and \
             networks.alpha.channels[0].key_file are set",
        ),
        (
            top("password_env = \"XDCC_TEST_NEVER_SET\""),
            "networks.alpha.password_env: environment variable is not set",
        ),
        (
            top(&format!("password_file = {missing:?}")),
            "networks.alpha.password_file: cannot read the file: ",
        ),
        (
            top(&format!("password_file = {empty:?}")),
            "networks.alpha.password_file: the secret is empty",
        ),
        (
            network("", &format!("key_file = {spaced:?}")),
            "networks.alpha.channels[0].key: must not contain a space or a comma",
        ),
        (
            with("host", "\"irc example\""),
            "networks.alpha.host: not a host name or an IP address",
        ),
        (top("port = 0"), "networks.alpha.port: must not be 0"),
        (
            with("nickname", "\"1finder\""),
            "networks.alpha.nickname: not a valid nickname",
        ),
        (
            with("nickname", "\"a234567890123456789012345678901\""),
            "networks.alpha.nickname: not a valid nickname",
        ),
        (
            with("name", "\"made-up\""),
            "networks.alpha.channels[0].name: not a valid channel name",
        ),
        (
            with("name", "\"#a,b\""),
            "networks.alpha.channels[0].name: not a valid channel name",
        ),
        (
            with("name", &format!("\"#{}\"", "x".repeat(510))),
            "networks.alpha.channels[0].name: line longer than 512 bytes",
        ),
        (
            network("", "[[networks.alpha.channels]]\nname = \"#Made-Up\""),
            "networks.alpha.channels[1].name: channel listed twice",
        ),
        (
            top(&format!("tls = false\nca_file = {text:?}")),
            "networks.alpha.ca_file: has no effect with tls = false",
        ),
        (
            top(&format!("ca_file = {missing:?}")),
            "networks.alpha.ca_file: cannot read the file: ",
        ),
        (
            top(&format!("ca_file = {text:?}")),
            "networks.alpha.ca_file: no certificate in the file",
        ),
        (
            top(&format!("ca_file = {broken:?}")),
            "networks.alpha.ca_file: invalid certificate",
        ),
        (
            "[networks.alpha]\nnickname = \"finder\"\n".to_owned(),
            "line 1: missing field `host`",
        ),
        (
            top("colour = 1"),
            "line 4: unknown field, expected one of `host`",
        ),
        (
            top("port = \"x\""),
            "line 4: invalid type: string, expected u16",
        ),
        (
            account(""),
            "networks.alpha.account.password: no password configured",
        ),
        (
            account(&format!("password_env = \"A\"\n{source}")),
            "networks.alpha.account.password: both networks.alpha.account.password_env and \
             networks.alpha.account.password_file are set",
        ),
        (
            account(&format!("password_file = {empty:?}")),
            "networks.alpha.account.password_file: the secret is empty",
        ),
        (
            named("\"\""),
            "networks.alpha.account.name: not a valid account name",
        ),
        (
            named("\"fin der\""),
            "networks.alpha.account.name: not a valid account name",
        ),
        (
            named("\"fin\\u0000der\""),
            "networks.alpha.account.name: not a valid account name",
        ),
        (
            with_account("tls = false", &format!("name = \"finder\"\n{source}")),
            "networks.alpha.account.allow_plaintext: must be true to send the password \
             with tls = false",
        ),
        (
            account(&format!("{source}\nallow_plaintext = true")),
            "networks.alpha.account.allow_plaintext: has no effect with tls = true",
        ),
        (with_account("", &source), "line 8: missing field `name`"),
        (
            account("colour = 1"),
            "line 10: unknown field, expected one of `name`",
        ),
        (
            nickserv(&password, good_address),
            "line 11: missing field `prefix`",
        ),
        (
            nickserv(&password, good_prefix),
            "line 11: missing field `address`",
        ),
        (
            nickserv(&password, &format!("{both}\ncolour = 1")),
            "line 14: unknown field, expected `address` or `prefix`",
        ),
        (
            nickserv(&spaced, &both),
            "networks.alpha.account.password: must not contain a space with NickServ",
        ),
        (
            nickserv(&long, &both),
            "networks.alpha.account.password: line longer than 512 bytes",
        ),
        (
            prefix("Other!u@host"),
            "networks.alpha.account.nickserv.prefix: the nickname differs from the one in address",
        ),
    ];
    for value in [
        "NickServ",
        "@services.host",
        "1NickServ@services.host",
        "NickServ@",
        "NickServ@a@b",
        "NickServ@services.host,other",
        "NickServ@services host",
    ] {
        cases.push((
            address(value),
            "networks.alpha.account.nickserv.address: not a nickname@server address",
        ));
    }
    for value in [
        "NickServ",
        "NickServ@host",
        "NickServ!u",
        "!u@host",
        "NickServ!@host",
        "NickServ!u@",
        "NickServ!u @host",
        "NickServ!u@ho\\u0001st",
    ] {
        cases.push((
            prefix(value),
            "networks.alpha.account.nickserv.prefix: not a nickname!user@host prefix",
        ));
    }

    for (content, expected) in cases {
        let error = load(&dir, &content).unwrap_err().to_string();
        assert!(error.starts_with(expected), "{error:?} for {content}");
    }

    let error = Config::load(missing.as_ref()).unwrap_err().to_string();
    assert!(
        error.starts_with(&format!("cannot read {missing}: ")),
        "{error}"
    );
}

#[test]
fn reads_a_secret_from_a_file_without_its_newline() {
    let dir = temp_dir("config", "newline");
    let password = file(&dir, "password", "pass word\r\n");
    let key = file(&dir, "key", "sesame\n");

    let config = load(
        &dir,
        &network(
            &format!("password_file = {password:?}"),
            &format!("key_file = {key:?}"),
        ),
    )
    .unwrap();

    let network = &config.networks[0];
    assert_eq!(network.password.as_ref().unwrap().expose(), "pass word");
    let key = network.channels[0].key.as_ref().unwrap();
    assert_eq!(key.expose(), "sesame");
}

#[test]
fn refuses_a_secret_with_a_line_break() {
    let dir = temp_dir("config", "line-break");
    let secret = file(&dir, "secret", "one\ntwo\n");
    let source = format!("password_file = {secret:?}");

    let error = load(&dir, &network(&source, "")).unwrap_err().to_string();
    assert_eq!(
        error,
        "networks.alpha.password: line break or NUL in outgoing text"
    );

    let source = format!("key_file = {secret:?}");
    let error = load(&dir, &network("", &source)).unwrap_err().to_string();
    assert_eq!(
        error,
        "networks.alpha.channels[0].key: line break or NUL in outgoing text"
    );

    let nul = file(&dir, "nul", "one\0two\n");
    for secret in [&secret, &nul] {
        let account = format!("name = \"finder\"\npassword_file = {secret:?}");
        let error = load(&dir, &with_account("", &account))
            .unwrap_err()
            .to_string();
        assert_eq!(
            error,
            "networks.alpha.account.password: must not contain a line break or NUL"
        );
    }
}

#[test]
fn errors_and_debug_never_show_a_secret() {
    let dir = temp_dir("config", "leaks");
    let secret = file(&dir, "secret", "hunter2\n");
    let spaced = file(&dir, "spaced", "hunter2 hunter2\n");

    let config = load(
        &dir,
        &(network(
            &format!("password_file = {secret:?}"),
            &format!("key_file = {secret:?}"),
        ) + &format!(
            "[networks.alpha.account]\nname = \"finder\"\npassword_file = {secret:?}\n"
        )),
    )
    .unwrap();
    let debug = format!("{config:?}");
    assert!(!debug.contains("hunter2"), "{debug}");

    let mistakes = [
        "password = \"hunter2\"",
        "hunter2 = 1",
        "\"hunter2`, expected hunter2\" = 1",
        "port = \"hunter2\"",
        "port = \"a\\\", expected hunter2\"",
        "tls = \"hunter2\"",
        "password_env = \"hunter2\"",
        "password_file = \"/nowhere/hunter2\"",
        "ca_file = \"/nowhere/hunter2\"",
        "password_env = hunter2",
        "password_env = \"hunter2",
        "hunter2",
        "x = \"hunter2\"\nx = \"hunter2\"",
        "hunter2 = 1\nhunter2 = 2",
    ];
    let mut contents: Vec<_> = mistakes.iter().map(|m| network(m, "")).collect();
    contents.push(network("", &format!("key_file = {spaced:?}")));
    contents.push(network("", "key = \"hunter2\""));
    for mistake in [
        "password = \"hunter2\"",
        "hunter2 = 1",
        "password_env = \"hunter2\"",
        "password_file = \"/nowhere/hunter2\"",
        "allow_plaintext = \"hunter2\"",
        "password_env = hunter2",
    ] {
        contents.push(with_account("", &format!("name = \"finder\"\n{mistake}")));
    }
    let source = format!("name = \"finder\"\npassword_file = {secret:?}");
    contents.push(with_account("tls = false", &source));
    contents.push(with_account(
        "",
        &format!("{source}\nallow_plaintext = true"),
    ));
    for mistake in [
        "token = \"hunter2\"",
        "token_env = \"hunter2\"",
        "token_file = \"/nowhere/hunter2\"",
        "listen = \"hunter2\"",
    ] {
        contents.push(with_web(mistake));
    }
    contents.push(with_web(&format!("token_file = {secret:?}")));
    contents.push(with_web(&format!("token_file = {spaced:?}")));
    contents.push(network("account = \"hunter2\"", ""));
    contents.push("networks = \"hunter2\"".to_owned());
    contents.push("[networks]\nalpha = \"hunter2\"".to_owned());

    for content in contents {
        let error = load(&dir, &content).unwrap_err();
        let shown = format!("{error} {error:?}");
        assert!(!shown.contains("hunter2"), "{shown} for {content}");
    }
}

/// A valid network and a web table holding `web`.
fn with_web(web: &str) -> String {
    network("", "") + &format!("[web]\n{web}\n")
}

#[test]
fn leaves_the_web_ui_off_without_its_table() {
    let dir = temp_dir("config", "web-off");

    assert!(load(&dir, &network("", "")).unwrap().web.is_none());
}

#[test]
fn loads_the_web_table() {
    let dir = temp_dir("config", "web");
    let token = file(&dir, "token", "made-up-token-16\n");
    let source = format!("token_file = {token:?}");

    for (extra, listen) in [
        ("", "127.0.0.1:8080"),
        ("listen = \"[::1]:0\"", "[::1]:0"),
        ("listen = \"0.0.0.0:80\"", "0.0.0.0:80"),
    ] {
        let config = load(&dir, &with_web(&format!("{source}\n{extra}"))).unwrap();

        let web = config.web.as_ref().unwrap();
        assert_eq!(web.listen, listen.parse().unwrap());
        assert_eq!(web.token.expose(), "made-up-token-16");
        let debug = format!("{config:?}");
        assert!(!debug.contains("made-up-token-16"), "{debug}");
    }

    let longest = file(&dir, "longest", &"~".repeat(256));
    load(&dir, &with_web(&format!("token_file = {longest:?}"))).unwrap();
}

#[test]
fn names_the_problem_of_the_web_table() {
    let dir = temp_dir("config", "web-problems");
    let token = |name: &str, content: &str| {
        let path = file(&dir, name, content);
        format!("token_file = {path:?}")
    };
    let good = token("good", "made-up-token-16");
    let length = "web.token: must be 16 to 256 characters long";
    let characters = "web.token: must only contain ASCII letters, digits and punctuation";

    for (web, expected) in [
        (String::new(), "web.token: no token configured"),
        (
            format!("token_env = \"A\"\n{good}"),
            "web.token: both web.token_env and web.token_file are set",
        ),
        (
            "token_env = \"XDCC_TEST_NEVER_SET\"".to_owned(),
            "web.token_env: environment variable is not set",
        ),
        (token("empty", "\n"), "web.token_file: the secret is empty"),
        (token("short", &"x".repeat(15)), length),
        (token("long", &"x".repeat(257)), length),
        (token("space", "made-up token 16"), characters),
        (token("accent", "made-up-tok\u{e9}n-16"), characters),
        (
            format!("{good}\nlisten = \"localhost:8080\""),
            "web.listen: not an IP address and a port",
        ),
        (
            format!("{good}\nlisten = \"127.0.0.1\""),
            "web.listen: not an IP address and a port",
        ),
        (
            format!("{good}\ncolour = 1"),
            "line 10: unknown field, expected one of `listen`",
        ),
    ] {
        let content = with_web(&web);
        let error = load(&dir, &content).unwrap_err().to_string();
        assert!(error.starts_with(expected), "{error:?} for {content}");
    }
}
