# We write our own small IRC layer instead of using the `irc` crate

The daemon needs little of the protocol: split lines, parse the prefix, command and parameters, encode a few commands and run one session loop per network. It must also survive hostile input, keep secrets out of logs and reconnect on its own. We write that layer in the daemon.

## Considered options

- **`irc` and `irc-proto` 1.1.0**: a maintained parser and client, but it does not fit these rules:
  - Lines have no length limit, and neither does the outgoing queue.
  - Debug output of its configuration and its trace logs contain the password and channel keys.
  - An outgoing line break silently cuts the message instead of being refused.
  - It does not reconnect, and open upstream reports cover an unnoticed silent server and a lost quit message.
  - Invalid UTF-8 is an error on the stream unless its default `encoding` feature is on.
  - It adds dependencies, including `chrono` and by default `native-tls`, under MPL-2.0.

## Consequences

- We own the parser and the handling of server quirks.
- Asking for packs is ours too: the requests and withdrawals, their pacing, the `DCC SEND` offers, `DCC RESUME` and `DCC ACCEPT`, and the refusals bots send in private.
- Account login is ours too: SASL PLAIN, and `IDENTIFY` to NickServ for networks without SASL. The operator picks one per network, and the daemon never falls back from one to the other.
