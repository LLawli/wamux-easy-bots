# wamux-easy-bots

Build WhatsApp bots for the [wamux](https://github.com/LLawli/wamux) daemon
without writing code, or with as much code as you want. A bot is a declarative
file (who it answers, which events it reacts to, and a flow with conditions and
loops that keeps a separate state for each person talking to it), and any step
can hand off to a script in any language whose output becomes the reply.

It is for people who already run wamux and want bots on it, including people
without much technical background.

> Work in progress: nothing to install yet. Requires wamux 0.2.2 or later.

A bot looks like [examples/cadastro-rpg/bot.kdl](examples/cadastro-rpg/bot.kdl);
[docs/contract.md](docs/contract.md) describes everything a bot file can say.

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
