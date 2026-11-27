# wamux-easy-bots

Build WhatsApp bots for the [wamux](https://github.com/LLawli/wamux) daemon
without writing code, or with as much code as you want. A bot is a declarative
file (who it answers, which events it reacts to, and a flow with conditions and
loops that keeps a separate state for each person talking to it), and any step
can hand off to a script in any language whose output becomes the reply.

It is for people who already run wamux and want bots on it, including people
without much technical background.

## Install

It needs [wamux](https://github.com/LLawli/wamux) 0.2.2 or later, running on
the same machine, and Rust (the version in `rust-toolchain.toml`). Bots that
make stickers also need ffmpeg (most distributions ship it with WebP support):

```sh
cargo install --locked --git https://github.com/LLawli/wamux-easy-bots
```

## Use

Write one `.kdl` file per bot. A bot looks like
[examples/cadastro-rpg/bot.kdl](examples/cadastro-rpg/bot.kdl), and
[docs/contract.md](docs/contract.md) describes everything a bot file can say.

```sh
wamux-easy-bots accounts       # wamux's accounts: the name `account` takes, and each number
wamux-easy-bots check ~/bots   # every problem in a bot file, and scripts that are not there
wamux-easy-bots run ~/bots     # runs every bot until stopped
```

A directory is searched for `.kdl` files, and a bot's scripts run in the
directory of its file. `run` finds wamux at `~/.local/state/wamux/wamux.sock`
(`--socket` or `WAMUX_SOCKET` to change it) and keeps the bots' memory in
`~/.local/state/wamux-easy-bots/bots.sqlite` (`--db` or `WAMUX_EASY_BOTS_DB`).
`RUST_LOG=debug` shows more of what it does.

## Development

```sh
scripts/setup.sh   # Git hooks, jj formatter, tool check
scripts/ci.sh      # every gate CI runs
```

See [CONTRIBUTING.md](CONTRIBUTING.md) for the project rules.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in this project by you, as defined in the Apache-2.0 license,
shall be dual licensed as above, without any additional terms or conditions.
