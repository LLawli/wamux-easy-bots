# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Fixed

- In a `flow` bot, a message that does not answer a waiting question no
  longer restarts the flow and drops the question; it is ignored until the
  question is answered or expires.
- A record found by `search` carries its key (`{{r.key}}`), so a flow can
  change or delete the record it found; before, the key read as empty, and a
  `save`/`delete` with an empty key silently wrote or removed the wrong
  record. An empty key now fails the run.

- Taking a reaction back no longer runs `on "reaction"` with an empty emoji.

### Added

- The bot file format: one KDL file per bot, with access rules, per-person
  flow state, stores, commands, events, conditions, loops and scripts
  ([docs/contract.md](docs/contract.md)). Loading a file reports every problem
  with its line and column, and suggests the closest name for a typo.
- Two example bots in `examples/`: a registration flow written in the file,
  and the same flow inside a script.
- `wamux-easy-bots run` runs every bot against wamux: each person keeps their
  own place in a flow, saved on disk so it survives a restart; messages sent
  in a row arrive in order; scripts run without a shell; waiting positions
  expire.
- `wamux-easy-bots check` checks bot files without running them, and the
  programs they run: a relative one (`./x.sh`) missing or not executable is
  an error; a program not in `PATH`, or a script file given to an interpreter
  that is not there, is a warning. `run` checks the same before starting.
- A script started by `run` gets the flow's variables in its stdin, under
  `vars` (lists from `search` included, each record with its `key`), so it
  can work on what the flow found. docs/contract.md now shows the stdin
  object.
- `map` lines can be `when <operator>="..." "<result>"`, with any condition
  operator (a regular expression, `contains`, `gte`...), tried in file order.
- `map "<var>" "<value>" { "oito" "8" ... else "?" }`: a lookup table in a
  bot file, such as a grade written out into a number.
- `search ... { where "<field>" contains="..." }`: a search compares fields
  with any condition operator, not only equality.
- `for ... index="<var>"` numbers the items from 1.
- `update "<store>" key="..." { field ... }` changes some fields of a record
  and keeps the rest; `save` replaces the whole record.
- `add "<var>" <number>`: counters and sums in a bot file, without a script.
- Group moderation: `remove-member` (the one named, mentioned, or replied
  to), `delete-message` (the message replied to) and the `admin=` /
  `not-admin=` conditions. Deleting someone else's message waits for
  LLawli/wamux#276 and says so.
- `sticker`: makes a sticker of the image or video sent with the command, or
  of the one it replies to (still or animated, through ffmpeg) and sends it.
  A reply that carries only the quoted id finds a media the bot saw arrive.
- `{{message.media.kind}}` (`image`, `video`, `audio`, `document`,
  `sticker`), `{{message.quoted.sender}}` and `{{message.quoted.media.kind}}`
  tell what a message carries and what it replies to.
- `try { ... } catch { ... }`: an action that fails runs `catch`, with
  `{{error.message}}`, instead of ending the run.
- `{{command.word.N}}` and `{{command.after.N}}` split a command's arguments
  (`!add 2 comprar leite`: `2` and `comprar leite`) without a script.
- `{{command.args}}` and `{{command.name}}`: the text after a command and
  the command itself, so `!anota comprar pão` needs no `ask`.
- `on "reaction"` takes reactions to the bot's own messages only, and a
  message sent with `name="<name>"` can have a handler of its own
  (`on "reaction" message="<name>"`), one dialog tree per message;
  `scope="all"` takes reactions to any message. Scripts name messages with
  `"name"` in their JSON output.
- `wamux-easy-bots accounts` lists wamux's accounts with their names and
  numbers, for writing a bot's `account` and `contact` lines.
- Votes on a bot's polls: a vote answers the `poll` the voter's flow waits on,
  or goes to `on "poll-vote"` or to a `forward` script, with the options chosen
  in `{{vote.options}}`. Polls are kept, so votes cast days later still count.
