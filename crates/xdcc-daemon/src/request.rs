//! Asks bots for packs, one at a time per bot, on the connection to their network.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::future;
use std::mem;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use crate::announcement::{PackNumber, strip_codes};
use crate::config::Network;
use crate::irc::{CaseMapping, Line, Message};
use crate::network::{nickname, redact};
use crate::offer::{Offer, OfferError};

const COMMAND_QUEUE: usize = 64;
const OFFER_LIMIT: Duration = Duration::from_secs(60);
// A late offer must not answer the next request.
const RESERVATION: Duration = Duration::from_secs(30);
/// How much of what a bot says is kept, in characters.
const TEXT_LIMIT: usize = 300;
const REFUSALS: [&str; 10] = [
    "denied",
    "all slots full",
    "queue of size",
    "already requested",
    "you can only have",
    "try again later",
    "try again tomorrow",
    "no new connections",
    "closing connection",
    "removed from queue",
];

/// The two ends of the requests to one network.
pub fn channel() -> (Requester, Inbox) {
    let (sender, receiver) = mpsc::channel(COMMAND_QUEUE);
    (Requester(sender), Inbox(receiver))
}

pub struct Requester(mpsc::Sender<Command>);

impl Requester {
    /// Asks `bot` for a pack and waits for its offer. Dropping the future, or the
    /// [`Request`] it returns, tells the session that the request is over.
    pub async fn ask(
        &self,
        bot: &str,
        number: PackNumber,
    ) -> Result<(Offer, Request), RequestError> {
        // Reserved first, so that dropping can always tell.
        let end = self.0.clone().reserve_owned().await;
        let end = end.map_err(|_| RequestError::NetworkDown)?;
        let token = Arc::new(());
        let (answer, answered) = oneshot::channel();
        let request = Request {
            token: token.clone(),
            end: Some(end),
            connected: false,
        };
        let ask = Command::Ask {
            token,
            bot: bot.to_owned(),
            number,
            answer,
        };
        let sent = self.0.send(ask).await;
        sent.map_err(|_| RequestError::NetworkDown)?;
        let offer = answered.await.map_err(|_| RequestError::NetworkDown)??;
        Ok((offer, request))
    }
}

/// A request a bot answered with an offer. It ends when dropped.
#[derive(Debug)]
pub struct Request {
    token: Arc<()>,
    end: Option<mpsc::OwnedPermit<Command>>,
    connected: bool,
}

impl Request {
    /// The transfer is connected: ending it no longer needs a word to the bot.
    pub fn connected(&mut self) {
        self.connected = true;
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        if let Some(end) = self.end.take() {
            end.send(Command::End {
                token: self.token.clone(),
                connected: self.connected,
            });
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestError {
    NetworkDown,
    BotBusy,
    BotOffline,
    NoSuchPack,
    Queued(String),
    Refused(String),
    /// No offer in time, with the last thing the bot said.
    Silent(Option<String>),
    Offer(OfferError),
}

type Answer = oneshot::Sender<Result<Offer, RequestError>>;

#[derive(Debug)]
pub(crate) enum Command {
    Ask {
        token: Arc<()>,
        bot: String,
        number: PackNumber,
        answer: Answer,
    },
    End {
        token: Arc<()>,
        connected: bool,
    },
}

pub struct Inbox(mpsc::Receiver<Command>);

impl Inbox {
    /// Pending for ever once the [`Requester`] is gone. Cancel safe.
    pub(crate) async fn next(&mut self) -> Command {
        match self.0.recv().await {
            Some(command) => command,
            None => future::pending().await,
        }
    }
}

struct Pending {
    answer: Answer,
    deadline: Instant,
    /// The last thing the bot said.
    heard: Option<String>,
}

enum State {
    /// Not sent yet.
    Waiting(Pending),
    Asked(Pending),
    Offered,
    /// Reserved until then.
    Withdrawn(Instant),
}

struct Slot {
    token: Arc<()>,
    bot: String,
    number: PackNumber,
    state: State,
}

/// The requests to one network. They outlive a session, as its transfers do.
pub(crate) struct Requests<'a> {
    network: &'a Network,
    /// One per bot, the oldest first.
    slots: Vec<Slot>,
    /// The bot and the text, so that they follow a bot that changes its nickname.
    withdrawals: VecDeque<(String, String)>,
}

impl<'a> Requests<'a> {
    pub(crate) fn new(network: &'a Network) -> Self {
        Self {
            network,
            slots: Vec::new(),
            withdrawals: VecDeque::new(),
        }
    }

    /// The connection is gone: only what still reserves a bot stays.
    pub(crate) fn disconnected(&mut self) {
        // Dropping the others answers that the network is down.
        self.slots
            .retain(|s| matches!(s.state, State::Offered | State::Withdrawn(_)));
        self.withdrawals.clear();
    }

    /// Takes commands while there is no connection, for as long as it is polled.
    pub(crate) async fn offline(&mut self, inbox: &mut Inbox) -> Infallible {
        loop {
            let command = inbox.next().await;
            self.command(command, false, CaseMapping::default());
            // Nobody to tell.
            self.withdrawals.clear();
        }
    }

    /// `ready` tells whether we are registered and logged in.
    pub(crate) fn command(&mut self, command: Command, ready: bool, casemapping: CaseMapping) {
        let now = Instant::now();
        match command {
            Command::Ask {
                token,
                bot,
                number,
                answer,
            } => {
                self.slots
                    .retain(|s| !matches!(s.state, State::Withdrawn(until) if until <= now));
                let refused = if !ready {
                    Some(RequestError::NetworkDown)
                } else if send_line(&bot, number).is_none() {
                    Some(RequestError::BotOffline)
                } else if self.find(&bot, casemapping).is_some() {
                    Some(RequestError::BotBusy)
                } else {
                    None
                };
                if let Some(error) = refused {
                    let _ = answer.send(Err(error));
                    return;
                }
                let state = State::Waiting(Pending {
                    answer,
                    deadline: now + OFFER_LIMIT,
                    heard: None,
                });
                self.slots.push(Slot {
                    token,
                    bot,
                    number,
                    state,
                });
            }
            Command::End { token, connected } => {
                let mut slots = self.slots.iter();
                let Some(at) = slots.position(|s| Arc::ptr_eq(&s.token, &token)) else {
                    return;
                };
                match self.slots.get(at).map(|slot| &slot.state) {
                    Some(State::Asked(_)) => drop(self.withdraw(at, now)),
                    Some(State::Offered) if !connected => drop(self.withdraw(at, now)),
                    Some(State::Waiting(_) | State::Offered) => drop(self.slots.remove(at)),
                    Some(State::Withdrawn(_)) | None => {}
                }
            }
        }
    }

    /// Reads what concerns the bots we asked.
    pub(crate) fn handle(&mut self, message: &Message, ours: &str, casemapping: CaseMapping) {
        let param = |at: usize| message.params.get(at).map_or("", String::as_str);
        let sender = message.sender().unwrap_or_default();
        match message.command.as_str() {
            "PRIVMSG" | "NOTICE" if casemapping.fold(param(0)) == casemapping.fold(ours) => {
                self.private(message, casemapping);
            }
            "NICK" => {
                let renamed = param(0);
                if !addressable(renamed) {
                    return;
                }
                if let Some(at) = self.find(sender, casemapping)
                    && let Some(slot) = self.slots.get_mut(at)
                {
                    slot.bot = renamed.to_owned();
                }
                let old = casemapping.fold(sender);
                for (bot, _) in &mut self.withdrawals {
                    if casemapping.fold(bot) == old {
                        *bot = renamed.to_owned();
                    }
                }
            }
            "QUIT" => {
                if let Some(at) = self.find(sender, casemapping)
                    && let Some(State::Waiting(_) | State::Asked(_)) =
                        self.slots.get(at).map(|slot| &slot.state)
                {
                    self.fail(at, RequestError::BotOffline, false);
                }
            }
            numeric if matches!(numeric.parse(), Ok(400..=599_u16)) => {
                if let Some(at) = self.asked(param(1), casemapping) {
                    let error = if numeric == "401" {
                        RequestError::BotOffline
                    } else {
                        let reason = message.params.last().map_or("", String::as_str);
                        RequestError::Refused(self.clean(reason))
                    };
                    self.fail(at, error, false);
                }
            }
            _ => {}
        }
    }

    /// Gives up on the requests whose time has passed.
    pub(crate) fn expire(&mut self, now: Instant) {
        let late = |slot: &Slot| match &slot.state {
            State::Waiting(pending) | State::Asked(pending) => pending.deadline <= now,
            State::Offered | State::Withdrawn(_) => false,
        };
        while let Some(at) = self.slots.iter().position(late) {
            let Some(slot) = self.slots.get_mut(at) else {
                return;
            };
            let sent = matches!(slot.state, State::Asked(_));
            let heard = match &mut slot.state {
                State::Waiting(pending) | State::Asked(pending) => pending.heard.take(),
                State::Offered | State::Withdrawn(_) => None,
            };
            self.fail(at, RequestError::Silent(heard), sent);
        }
    }

    /// When there is something to do next, `allowed` being when we may send.
    pub(crate) fn wake(&self, allowed: Instant) -> Option<Instant> {
        let queued = (!self.withdrawals.is_empty()).then_some(allowed);
        let due = |slot: &Slot| match &slot.state {
            State::Waiting(pending) => Some(allowed.min(pending.deadline)),
            State::Asked(pending) => Some(pending.deadline),
            State::Offered | State::Withdrawn(_) => None,
        };
        self.slots.iter().filter_map(due).chain(queued).min()
    }

    /// The next line to send, withdrawals first.
    pub(crate) fn next_line(&mut self) -> Option<Line> {
        while let Some((bot, text)) = self.withdrawals.pop_front() {
            if let Ok(line) = Line::new("PRIVMSG", &[&bot, &text]) {
                return Some(line);
            }
        }
        loop {
            let waiting = |slot: &Slot| matches!(slot.state, State::Waiting(_));
            let at = self.slots.iter().position(waiting)?;
            let slot = self.slots.get_mut(at)?;
            // A bot may have taken a name too long to write to.
            let Some(line) = send_line(&slot.bot, slot.number) else {
                self.fail(at, RequestError::BotOffline, false);
                continue;
            };
            slot.state = match mem::replace(&mut slot.state, State::Offered) {
                State::Waiting(pending) => State::Asked(pending),
                other => other,
            };
            return Some(line);
        }
    }

    fn private(&mut self, message: &Message, casemapping: CaseMapping) {
        let bot = message.prefix.as_deref().and_then(nickname);
        let text = message.params.last().map_or("", String::as_str);
        let offer = (message.command == "PRIVMSG")
            .then(|| Offer::parse(text, self.network.allow_private_addresses))
            .flatten();
        let Some(at) = bot.and_then(|bot| self.asked(bot, casemapping)) else {
            if offer.is_some() {
                let from = message.sender();
                tracing::debug!(network = %self.network.name, ?from, "offer ignored");
            }
            return;
        };
        match offer {
            Some(Ok(offer)) => {
                if let Some(slot) = self.slots.get_mut(at)
                    && let State::Asked(pending) = mem::replace(&mut slot.state, State::Offered)
                {
                    let _ = pending.answer.send(Ok(offer));
                }
            }
            Some(Err(error)) => self.fail(at, RequestError::Offer(error), true),
            None => self.said(at, text),
        }
    }

    /// The bot we asked said something: a refusal, or not.
    fn said(&mut self, at: usize, text: &str) {
        let text = self.clean(text);
        let said = text.to_lowercase();
        // The file name follows, and may hold any of the phrases.
        if !said.contains("sending you") {
            if said.contains("added you to the") {
                return self.fail(at, RequestError::Queued(text), true);
            }
            if said.contains("invalid pack number") {
                return self.fail(at, RequestError::NoSuchPack, false);
            }
            if REFUSALS.iter().any(|phrase| said.contains(phrase)) {
                let withdraw = said.contains("already");
                return self.fail(at, RequestError::Refused(text), withdraw);
            }
        }
        if let Some(Slot {
            state: State::Asked(pending),
            ..
        }) = self.slots.get_mut(at)
        {
            pending.heard = Some(text);
        }
    }

    fn clean(&self, text: &str) -> String {
        let text = redact(self.network, &strip_codes(text));
        text.chars().take(TEXT_LIMIT).collect()
    }

    fn fail(&mut self, at: usize, error: RequestError, withdraw: bool) {
        let state = if withdraw {
            self.withdraw(at, Instant::now())
        } else {
            Some(self.slots.remove(at).state)
        };
        if let Some(State::Waiting(pending) | State::Asked(pending)) = state {
            let _ = pending.answer.send(Err(error));
        }
    }

    /// Tells the bot to forget the request, and returns the state it was in.
    fn withdraw(&mut self, at: usize, now: Instant) -> Option<State> {
        let slot = self.slots.get_mut(at)?;
        let remove = format!("XDCC REMOVE {}", slot.number.get());
        // In this order, so that nothing starts from the queue in between.
        for text in [remove, "XDCC CANCEL".to_owned()] {
            self.withdrawals.push_back((slot.bot.clone(), text));
        }
        let withdrawn = State::Withdrawn(now + RESERVATION);
        Some(mem::replace(&mut slot.state, withdrawn))
    }

    fn find(&self, bot: &str, casemapping: CaseMapping) -> Option<usize> {
        let bot = casemapping.fold(bot);
        self.slots
            .iter()
            .position(|slot| casemapping.fold(&slot.bot) == bot)
    }

    /// The slot of `bot`, if we are waiting for its answer.
    fn asked(&self, bot: &str, casemapping: CaseMapping) -> Option<usize> {
        let at = self.find(bot, casemapping)?;
        let state = &self.slots.get(at)?.state;
        matches!(state, State::Asked(_)).then_some(at)
    }
}

// A name from the index must not reach a channel or several users.
fn addressable(bot: &str) -> bool {
    !bot.contains(',') && !bot.starts_with(['#', '&', '+', '!', '$', '@', '%'])
}

fn send_line(bot: &str, number: PackNumber) -> Option<Line> {
    let text = format!("XDCC SEND #{}", number.get());
    let line = Line::new("PRIVMSG", &[bot, &text]).ok();
    line.filter(|_| addressable(bot))
}
