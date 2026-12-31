//! Logs in to an account with SASL PLAIN, one message of the server at a time.

use std::error::Error;
use std::fmt::{self, Display};
use std::io;

use crate::config::{Account, Secret};
use crate::irc::{Line, Message};

// The longest `AUTHENTICATE` parameter.
const CHUNK: usize = 400;

pub(crate) struct Login {
    payload: Secret,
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

impl Login {
    pub(crate) fn new(account: &Account) -> Self {
        Self {
            payload: account.sasl_plain(),
            step: Step::Capabilities {
                sasl: false,
                plain: false,
            },
        }
    }

    pub(crate) fn done(&self) -> bool {
        matches!(self.step, Step::Nothing)
    }

    /// The lines to send in answer to `message`, or why the login failed.
    pub(crate) fn handle(&mut self, message: &Message) -> io::Result<Vec<Line>> {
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

    fn answer(&self) -> io::Result<Vec<Line>> {
        let payload = self.payload.expose();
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
