//! Logs in to an account with SASL PLAIN or with NickServ, one message of the server at a time.

use std::error::Error;
use std::fmt::{self, Display};
use std::io;
use std::time::Duration;

use tokio::time::Instant;

use crate::config::{Account, NickServ};
use crate::irc::{Line, Message, same_name};

// The longest `AUTHENTICATE` parameter.
const CHUNK: usize = 400;
const CONFIRMATION_LIMIT: Duration = Duration::from_secs(30);
const CONFIRMATIONS: [&str; 3] = [
    "you are now identified",
    "password accepted",
    "you are now logged in",
];
// Not "is not registered": services also greet an unregistered nickname with it.
const REFUSALS: [&str; 4] = [
    "invalid password",
    "password incorrect",
    "incorrect password",
    "authentication failed",
];

pub(crate) struct Login<'a> {
    account: &'a Account,
    step: Step,
}

/// The server refused the password: trying again soon cannot help.
#[derive(Debug)]
pub(crate) struct LoginRefused(String);

impl Display for LoginRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "login refused: {}", self.0)
    }
}

impl Error for LoginRefused {}

/// What the daemon waits for.
enum Step {
    /// The capabilities, which may take several lines.
    Capabilities {
        sasl: bool,
        plain: bool,
    },
    Acknowledgement,
    Challenge,
    Result,
    /// The welcome, before identifying with NickServ.
    Welcome,
    Confirmation {
        deadline: Instant,
        /// The last thing NickServ said.
        heard: Option<String>,
    },
    Nothing,
}

/// The pieces the payload is sent in.
pub(crate) fn chunks(payload: &str) -> impl Iterator<Item = &str> {
    // Base64 is ASCII, so no piece is ever dropped.
    payload
        .as_bytes()
        .chunks(CHUNK)
        .filter_map(|chunk| std::str::from_utf8(chunk).ok())
}

impl<'a> Login<'a> {
    pub(crate) fn new(account: &'a Account) -> Self {
        let step = match account.nickserv {
            Some(_) => Step::Welcome,
            None => Step::Capabilities {
                sasl: false,
                plain: false,
            },
        };
        Self { account, step }
    }

    /// When to stop waiting for NickServ.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        match self.step {
            Step::Confirmation { deadline, .. } => Some(deadline),
            _ => None,
        }
    }

    /// Why the login failed, once the deadline has passed.
    pub(crate) fn expired(&self) -> io::Error {
        match &self.step {
            // It answered, most likely with a refusal in words we don't know.
            Step::Confirmation {
                heard: Some(text), ..
            } => refused(format!("NickServ did not confirm: {text}")),
            _ => nickserv_failed("NickServ did not answer"),
        }
    }

    pub(crate) fn done(&self) -> bool {
        matches!(self.step, Step::Nothing)
    }

    /// The lines to send in answer to `message`, or why the login failed.
    pub(crate) fn handle(&mut self, message: &Message) -> io::Result<Vec<Line>> {
        if let Some(nickserv) = &self.account.nickserv {
            return self.identify(nickserv, message);
        }
        let param = |at: usize| message.params.get(at).map_or("", String::as_str);
        let reason = message.params.last().map_or("", String::as_str);
        let command = message.command.as_str();
        match command {
            "CAP" => self.capability(message),
            "AUTHENTICATE" => match self.step {
                Step::Challenge if param(0) == "+" => {
                    self.step = Step::Result;
                    self.answer()
                }
                _ => Err(failed("unexpected challenge from the server")),
            },
            "903" if matches!(self.step, Step::Result) => {
                self.step = Step::Nothing;
                Ok(vec![line("CAP", &["END"])?])
            }
            // The list of mechanisms, then 904 tells that ours was refused.
            "908" if matches!(self.step, Step::Result) => Ok(Vec::new()),
            "902" => Err(refused(format!("{command}: {reason}"))),
            "904" if matches!(self.step, Step::Result) => {
                Err(refused(format!("{command}: {reason}")))
            }
            "001" => Err(failed("welcomed before the login succeeded")),
            "421"
                if ["CAP", "AUTHENTICATE"]
                    .iter()
                    .any(|ours| param(1).eq_ignore_ascii_case(ours)) =>
            {
                Err(failed(format!("{command} {}: {reason}", param(1))))
            }
            "410" | "901" | "904" | "905" | "906" | "907" | "908" => {
                Err(failed(format!("{command}: {reason}")))
            }
            _ => Ok(Vec::new()),
        }
    }

    fn capability(&mut self, message: &Message) -> io::Result<Vec<Line>> {
        let param = |at: usize| message.params.get(at).map_or("", String::as_str);
        let mut listed = message
            .params
            .last()
            .map_or("", String::as_str)
            .split_whitespace();
        let subcommand = param(1).to_ascii_uppercase();
        match (&mut self.step, subcommand.as_str()) {
            (Step::Capabilities { sasl, plain }, "LS") => {
                for capability in listed {
                    let (name, mechanisms) = capability.split_once('=').unwrap_or((capability, ""));
                    if name == "sasl" {
                        *sasl = true;
                        // Without a list, PLAIN is worth a try.
                        *plain |= mechanisms.is_empty()
                            || mechanisms
                                .split(',')
                                .any(|m| m.eq_ignore_ascii_case("PLAIN"));
                    }
                }
                if message.params.len() > 3 && param(2) == "*" {
                    return Ok(Vec::new());
                }
                if !*sasl {
                    return Err(failed("the server does not offer SASL"));
                }
                if !*plain {
                    return Err(failed("the server does not offer SASL PLAIN"));
                }
                self.step = Step::Acknowledgement;
                Ok(vec![line("CAP", &["REQ", "sasl"])?])
            }
            (Step::Acknowledgement, "ACK") if listed.any(|c| c == "sasl") => {
                self.step = Step::Challenge;
                Ok(vec![line("AUTHENTICATE", &["PLAIN"])?])
            }
            (Step::Acknowledgement, "ACK" | "NAK") => {
                Err(failed("the server did not grant the SASL capability"))
            }
            _ => Ok(Vec::new()),
        }
    }

    fn identify(&mut self, nickserv: &NickServ, message: &Message) -> io::Result<Vec<Line>> {
        let param = |at: usize| message.params.get(at).map_or("", String::as_str);
        let text = message.params.last().map_or("", String::as_str);
        let command = message.command.as_str();
        let address = nickserv.address.as_str();
        let nickname = address.split_once('@').map_or(address, |(nick, _)| nick);
        match &mut self.step {
            Step::Welcome if command == "001" => {
                self.step = Step::Confirmation {
                    deadline: Instant::now() + CONFIRMATION_LIMIT,
                    heard: None,
                };
                let line = self.account.identify(address).map_err(io::Error::other)?;
                return Ok(vec![line]);
            }
            Step::Confirmation { heard, .. } => match command {
                "900" => self.step = Step::Nothing,
                "NOTICE" | "PRIVMSG"
                    if message
                        .sender()
                        .is_some_and(|sender| same_name(sender, nickname)) =>
                {
                    if message.prefix.as_ref() == Some(&nickserv.prefix) {
                        // Services put bold and colour codes around words.
                        let mut said = text.to_ascii_lowercase();
                        said.retain(|c| !c.is_control());
                        if REFUSALS.iter().any(|phrase| said.contains(phrase)) {
                            return Err(refused(format!("NickServ: {text}")));
                        }
                        if CONFIRMATIONS.iter().any(|phrase| said.contains(phrase)) {
                            self.step = Step::Nothing;
                            return Ok(Vec::new());
                        }
                    }
                    *heard = Some(text.to_owned());
                }
                numeric
                    if matches!(numeric.parse(), Ok(400..=599_u16))
                        && (same_name(param(1), address) || same_name(param(1), nickname)) =>
                {
                    return Err(nickserv_failed(format!("{numeric}: {text}")));
                }
                _ => {}
            },
            _ => {}
        }
        Ok(Vec::new())
    }

    fn answer(&self) -> io::Result<Vec<Line>> {
        let payload = self.account.sasl_plain();
        let payload = payload.expose();
        let mut lines = chunks(payload)
            .map(|chunk| line("AUTHENTICATE", &[chunk]))
            .collect::<io::Result<Vec<_>>>()?;
        // A full last piece does not tell the server that it is the last.
        if payload.len().is_multiple_of(CHUNK) {
            lines.push(line("AUTHENTICATE", &["+"])?);
        }
        Ok(lines)
    }
}

fn line(command: &str, params: &[&str]) -> io::Result<Line> {
    Line::new(command, params).map_err(io::Error::other)
}

fn failed(why: impl Display) -> io::Error {
    io::Error::other(format!("SASL login failed: {why}"))
}

fn refused(why: String) -> io::Error {
    io::Error::other(LoginRefused(why))
}

fn nickserv_failed(why: impl Display) -> io::Error {
    io::Error::other(format!("NickServ login failed: {why}"))
}
