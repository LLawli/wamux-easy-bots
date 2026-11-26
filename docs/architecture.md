# Architecture

For contributors. What a bot file may say is in [contract.md](contract.md);
what the bots need from wamux is in [wamux.md](wamux.md).

## The path of an event

```
wamux socket ──> relay ──> router ──> position queue ──> flow engine ──> effects
 (gRPC)        event.rs   which bots   one per person     cursor, vars    wamux, SQLite,
                          get it       (or chat)          ask/poll wait   scripts
```

| Module | Does |
|---|---|
| `contract` | Parses a bot file (KDL v2) into a checked `Bot`, with every problem and its position. |
| `relay`, `event` | The only code that sees wamux's wire types: connects, lists accounts, subscribes, sends. Everything else sees `event::*`. |
| `router` | Pure: for an event, which bots get it (account, `listen`, trigger), and the text without the bot's own mention. Remembers the ids the bots sent, to drop their echoes and to tell whose reply a reply is. |
| `runtime` | Reads the stream, routes, and runs one queue per position, so a person's messages are handled in order and different people in parallel. Waits for server acks, sweeps expired positions, follows presence. |
| `flow` | Runs a bot's actions. A position is a `Cursor` (stack of blocks, loop counters, variables) that serializes, so a flow waiting on an `ask` survives a restart. Everything outside goes through the `Effects` trait. |
| `script` | Child processes, never a shell; stdin is the event as JSON. |
| `store` | SQLite: stores (records as JSON, expression indexes on declared fields), saved positions, and the polls the bots sent with the secret their votes open with. |
| `load`, `main.rs` | Finding the bot files and the command line. |

## Decisions

- **The position is data, not a task.** A waiting flow is a saved cursor, not
  a suspended future: it survives restarts, and a cursor that no longer fits
  the bot file fails instead of resuming in the wrong place.
- **SQLite for memory**, measured against redb: equal durable write rates,
  and a search by a record's field ~6000x faster with an expression index.
- **Ordered sends wait for the server's ack**, because wamux answers a send
  when it leaves, not when WhatsApp took it.
- **Votes are opened by wamux** (`AggregatePollVotes`) with the secret kept
  when the poll was sent. The key depends on the creator and voter pair, and
  a poll this account sends is created under its `@lid`, so that pair is
  tried first. The vote itself is read out of the raw `wa.Message` with
  `waproto` 0.6, the last on prost 0.14, as wamux-omarchy does.
- **wamux-proto from a release tag** of the wamux repository (it is not on
  crates.io), the same pin wamux-omarchy uses.

## Tests

`tests/support/fake_relay.rs` is wamux on a real Unix socket: it records every
request, answers what the test scripted, and can answer sends with new ids and
ack them as WhatsApp would. `tests/runtime.rs` runs bots end to end against
it; `tests/cli.rs` runs the binary.
