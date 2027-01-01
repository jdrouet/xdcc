//! The configuration file of the daemon.

use std::collections::BTreeMap;
use std::fmt;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::{env, fs, io};

use base64::prelude::{BASE64_STANDARD, Engine as _};
use serde::Deserialize;
use tokio_rustls::rustls::RootCertStore;
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};

use crate::irc::{InvalidLine, Line, same_name};

#[derive(Debug)]
pub struct Config {
    /// Where the packs are kept.
    pub database: PathBuf,
    pub networks: Vec<Network>,
    /// `None` when the web UI is off.
    pub web: Option<Web>,
}

#[derive(Debug)]
pub struct Web {
    pub listen: SocketAddr,
    pub token: Secret,
}

#[derive(Debug)]
pub struct Network {
    pub name: String,
    pub host: String,
    pub port: u16,
    /// The roots to trust, or `None` for plaintext.
    pub tls: Option<RootCertStore>,
    pub nickname: String,
    pub password: Option<Secret>,
    pub account: Option<Account>,
    pub channels: Vec<Channel>,
    /// Lets files come from loopback, private and other non-public addresses.
    pub allow_private_addresses: bool,
}

#[derive(Debug)]
pub struct Channel {
    pub name: String,
    pub key: Option<Secret>,
}

pub struct Secret(String);

#[derive(Debug)]
pub struct Account {
    pub name: String,
    pub password: Secret,
    /// How to log in on a network without SASL.
    pub nickserv: Option<NickServ>,
}

#[derive(Debug)]
pub struct NickServ {
    /// `nickname@server`, where the password goes.
    pub address: String,
    /// `nickname!user@host`, the only sender to believe.
    pub prefix: String,
}

impl Account {
    pub(crate) fn identify(&self, address: &str) -> Result<Line, InvalidLine> {
        let text = format!("IDENTIFY {} {}", self.name, self.password.expose());
        Line::new("PRIVMSG", &[address, &text])
    }

    /// What SASL PLAIN sends to log in.
    pub fn sasl_plain(&self) -> Secret {
        let message = format!("\0{}\0{}", self.name, self.password.expose());
        Secret(BASE64_STANDARD.encode(message))
    }
}

impl Secret {
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// Why the configuration cannot be used. It never quotes a configured value.
#[derive(Debug)]
pub enum ConfigError {
    Read { path: PathBuf, source: io::Error },
    Syntax { line: usize, message: String },
    Invalid { key: String, problem: String },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read { path, source } => write!(f, "cannot read {}: {source}", path.display()),
            Self::Syntax { line, message } => write!(f, "line {line}: {message}"),
            Self::Invalid { key, problem } => write!(f, "{key}: {problem}"),
        }
    }
}

impl std::error::Error for ConfigError {}

fn invalid(key: impl Into<String>, problem: impl Into<String>) -> ConfigError {
    ConfigError::Invalid {
        key: key.into(),
        problem: problem.into(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    #[serde(default = "default_database")]
    database: PathBuf,
    #[serde(default)]
    networks: BTreeMap<String, RawNetwork>,
    web: Option<RawWeb>,
}

fn default_database() -> PathBuf {
    PathBuf::from("xdcc.db")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawWeb {
    listen: Option<String>,
    token_env: Option<String>,
    token_file: Option<PathBuf>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawNetwork {
    host: String,
    nickname: String,
    port: Option<u16>,
    tls: Option<bool>,
    ca_file: Option<PathBuf>,
    password_env: Option<String>,
    password_file: Option<PathBuf>,
    account: Option<RawAccount>,
    #[serde(default)]
    allow_private_addresses: bool,
    #[serde(default)]
    channels: Vec<RawChannel>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAccount {
    name: String,
    password_env: Option<String>,
    password_file: Option<PathBuf>,
    #[serde(default)]
    allow_plaintext: bool,
    nickserv: Option<RawNickServ>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawNickServ {
    address: String,
    prefix: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawChannel {
    name: String,
    key_env: Option<String>,
    key_file: Option<PathBuf>,
}

impl Config {
    /// Reads the file and the secrets and certificates it points to.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_owned(),
            source,
        })?;
        let raw: RawConfig = toml::from_str(&text).map_err(|error| syntax(&text, &error))?;
        if raw.networks.is_empty() {
            return Err(invalid("networks", "no network configured"));
        }
        let networks = raw
            .networks
            .into_iter()
            .map(|(name, raw)| network(name, raw))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            database: raw.database,
            networks,
            web: raw.web.map(web).transpose()?,
        })
    }
}

// The parser's message can quote the file, which may hold a secret.
fn syntax(text: &str, error: &toml::de::Error) -> ConfigError {
    let start = error.span().map_or(0, |span| span.start);
    let line = 1 + text.bytes().take(start).filter(|&b| b == b'\n').count();
    let mut message = error.message().to_owned();
    if !message.starts_with("missing field ")
        && let Some(quote) = message.find(['"', '`'])
    {
        let expected = message
            .rfind(", expected ")
            .and_then(|at| message.get(at..))
            .unwrap_or_default()
            .to_owned();
        message.truncate(quote);
        let head = message.trim_end();
        let head = head.strip_suffix(", expected").unwrap_or(head);
        message = format!("{head}{expected}");
    }
    ConfigError::Syntax { line, message }
}

fn web(raw: RawWeb) -> Result<Web, ConfigError> {
    let listen = match raw.listen {
        Some(listen) => listen
            .parse()
            .map_err(|_| invalid("web.listen", "not an IP address and a port"))?,
        None => SocketAddr::from((Ipv4Addr::LOCALHOST, 8080)),
    };
    let token = secret("web.token", raw.token_env, raw.token_file)?
        .ok_or_else(|| invalid("web.token", "no token configured"))?;
    // What a browser can send in a header.
    if !token.expose().bytes().all(|b| b.is_ascii_graphic()) {
        return Err(invalid(
            "web.token",
            "must only contain ASCII letters, digits and punctuation",
        ));
    }
    if !(16..=256).contains(&token.expose().len()) {
        return Err(invalid("web.token", "must be 16 to 256 characters long"));
    }
    Ok(Web { listen, token })
}

fn network(name: String, raw: RawNetwork) -> Result<Network, ConfigError> {
    let at = |field: &str| format!("networks.{name}.{field}");
    if ServerName::try_from(raw.host.as_str()).is_err() {
        return Err(invalid(at("host"), "not a host name or an IP address"));
    }
    if raw.port == Some(0) {
        return Err(invalid(at("port"), "must not be 0"));
    }
    if !valid_nickname(&raw.nickname) {
        return Err(invalid(at("nickname"), "not a valid nickname"));
    }
    let tls = raw.tls.unwrap_or(true);
    let roots = match (tls, raw.ca_file) {
        (false, Some(_)) => return Err(invalid(at("ca_file"), "has no effect with tls = false")),
        (false, None) => None,
        (true, Some(file)) => Some(private_roots(&at("ca_file"), &file)?),
        (true, None) => Some(RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        }),
    };
    let password = secret(&at("password"), raw.password_env, raw.password_file)?;
    if let Some(password) = &password {
        Line::new("PASS", &[password.expose()])
            .map_err(|error| invalid(at("password"), error.to_string()))?;
    }
    let account = raw
        .account
        .map(|raw| account(&at("account"), tls, raw))
        .transpose()?;
    if raw.channels.is_empty() {
        return Err(invalid(at("channels"), "no channel configured"));
    }
    let mut channels: Vec<Channel> = Vec::new();
    for (index, raw) in raw.channels.into_iter().enumerate() {
        let channel = channel(&at(&format!("channels[{index}]")), raw)?;
        if channels.iter().any(|c| same_name(&c.name, &channel.name)) {
            return Err(invalid(
                at(&format!("channels[{index}].name")),
                "channel listed twice",
            ));
        }
        channels.push(channel);
    }
    Ok(Network {
        name,
        host: raw.host,
        port: raw.port.unwrap_or(if tls { 6697 } else { 6667 }),
        tls: roots,
        nickname: raw.nickname,
        password,
        account,
        channels,
        allow_private_addresses: raw.allow_private_addresses,
    })
}

fn account(at: &str, tls: bool, raw: RawAccount) -> Result<Account, ConfigError> {
    let name = raw.name;
    if name.is_empty() || name.contains(|c: char| c == ' ' || c.is_control()) {
        return Err(invalid(format!("{at}.name"), "not a valid account name"));
    }
    let password_path = format!("{at}.password");
    let password = secret(&password_path, raw.password_env, raw.password_file)?
        .ok_or_else(|| invalid(&password_path, "no password configured"))?;
    if password.expose().contains(['\r', '\n', '\0']) {
        return Err(invalid(
            password_path,
            "must not contain a line break or NUL",
        ));
    }
    let problem = match (tls, raw.allow_plaintext) {
        (false, false) => Some("must be true to send the password with tls = false"),
        (true, true) => Some("has no effect with tls = true"),
        _ => None,
    };
    if let Some(problem) = problem {
        return Err(invalid(format!("{at}.allow_plaintext"), problem));
    }
    let nickserv = raw
        .nickserv
        .map(|raw| nickserv(&format!("{at}.nickserv"), raw))
        .transpose()?;
    let account = Account {
        name,
        password,
        nickserv,
    };
    if let Some(nickserv) = &account.nickserv {
        if account.password.expose().contains(' ') {
            return Err(invalid(
                password_path,
                "must not contain a space with NickServ",
            ));
        }
        account
            .identify(&nickserv.address)
            .map_err(|error| invalid(password_path, error.to_string()))?;
    }
    Ok(account)
}

fn nickserv(at: &str, raw: RawNickServ) -> Result<NickServ, ConfigError> {
    let RawNickServ { address, prefix } = raw;
    let server = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_');
    let Some((nickname, _)) = address.split_once('@').filter(|(nickname, host)| {
        valid_nickname(nickname) && !host.is_empty() && host.bytes().all(server)
    }) else {
        return Err(invalid(
            format!("{at}.address"),
            "not a nickname@server address",
        ));
    };
    let part =
        |text: &str| !text.is_empty() && !text.contains(|c: char| c == ' ' || c.is_control());
    let Some((sender, _)) = prefix.split_once('!').filter(|(sender, rest)| {
        part(sender)
            && rest
                .split_once('@')
                .is_some_and(|(user, host)| part(user) && part(host))
    }) else {
        return Err(invalid(
            format!("{at}.prefix"),
            "not a nickname!user@host prefix",
        ));
    };
    if !same_name(sender, nickname) {
        return Err(invalid(
            format!("{at}.prefix"),
            "the nickname differs from the one in address",
        ));
    }
    Ok(NickServ { address, prefix })
}

fn channel(at: &str, raw: RawChannel) -> Result<Channel, ConfigError> {
    let name = raw.name;
    if !name.starts_with(['#', '&', '+', '!'])
        || name.contains(|c: char| c == ' ' || c == ',' || c.is_control())
    {
        return Err(invalid(format!("{at}.name"), "not a valid channel name"));
    }
    Line::new("JOIN", &[&name])
        .map_err(|error| invalid(format!("{at}.name"), error.to_string()))?;
    let key_path = format!("{at}.key");
    let key = secret(&key_path, raw.key_env, raw.key_file)?;
    if let Some(key) = &key {
        if key.expose().contains([' ', ',']) {
            return Err(invalid(key_path, "must not contain a space or a comma"));
        }
        Line::new("JOIN", &[&name, key.expose()])
            .map_err(|error| invalid(key_path, error.to_string()))?;
    }
    Ok(Channel { name, key })
}

// RFC 2812 characters, with a longer limit than its 9.
fn valid_nickname(nickname: &str) -> bool {
    let first = |b: u8| b.is_ascii_alphabetic() || matches!(b, b'['..=b'`' | b'{'..=b'}');
    nickname.len() <= 30
        && nickname.bytes().next().is_some_and(first)
        && nickname
            .bytes()
            .all(|b| first(b) || b.is_ascii_digit() || b == b'-')
}

/// Reads the secret `{key}_env` or `{key}_file` points to.
fn secret(
    key: &str,
    var: Option<String>,
    file: Option<PathBuf>,
) -> Result<Option<Secret>, ConfigError> {
    let (key, value) = match (var, file) {
        (None, None) => return Ok(None),
        (Some(_), Some(_)) => {
            let problem = format!("both {key}_env and {key}_file are set");
            return Err(invalid(key, problem));
        }
        (Some(var), None) => {
            let key = format!("{key}_env");
            let value = env::var(var).map_err(|error| match error {
                env::VarError::NotPresent => invalid(&key, "environment variable is not set"),
                env::VarError::NotUnicode(_) => invalid(&key, "environment variable is not UTF-8"),
            })?;
            (key, value)
        }
        (None, Some(file)) => {
            let key = format!("{key}_file");
            let mut value = fs::read_to_string(file)
                .map_err(|error| invalid(&key, format!("cannot read the file: {error}")))?;
            if value.ends_with('\n') {
                value.pop();
                if value.ends_with('\r') {
                    value.pop();
                }
            }
            (key, value)
        }
    };
    if value.is_empty() {
        return Err(invalid(key, "the secret is empty"));
    }
    Ok(Some(Secret(value)))
}

fn private_roots(key: &str, file: &Path) -> Result<RootCertStore, ConfigError> {
    let pem =
        fs::read(file).map_err(|error| invalid(key, format!("cannot read the file: {error}")))?;
    let mut roots = RootCertStore::empty();
    for certificate in CertificateDer::pem_slice_iter(&pem) {
        certificate
            .ok()
            .and_then(|certificate| roots.add(certificate).ok())
            .ok_or_else(|| invalid(key, "invalid certificate"))?;
    }
    if roots.is_empty() {
        return Err(invalid(key, "no certificate in the file"));
    }
    Ok(roots)
}
