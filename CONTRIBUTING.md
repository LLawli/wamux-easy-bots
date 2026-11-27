# Contributing

## Environment

- **Rust**: the exact version is pinned in `rust-toolchain.toml`; `rustup`
  installs it on the first `cargo` call. `rust-version` in `Cargo.toml` follows
  it.
- **Other tools** (Node for Husky, cargo-deny, shellcheck, actionlint): pinned
  in `mise.toml` and installed with [mise](https://mise.jdx.dev). CI installs
  the same versions from that file. Without shellcheck, `scripts/ci.sh` runs it
  from a Docker image of the same version.
- **ffmpeg** with the libwebp encoders, from the system's packages: the
  sticker tests convert real images and videos.
- **Husky**: pinned exactly in `package.json`, locked in `package-lock.json`.
  Node is a development tool here only; the project has no JavaScript.

After cloning, run `scripts/setup.sh` once: it installs the pinned tools, runs
`npm ci` (which installs the Husky hooks) and configures `jj fix`.

A version bump (Rust or a tool) is a change of its own, together with whatever
the new version finds.

## Gates

`scripts/ci.sh` is the only definition of a green build, and CI runs the same
script:

| Gate       | Command                                                        |
|------------|----------------------------------------------------------------|
| fmt        | `cargo fmt --all --check`                                      |
| clippy     | `cargo clippy --all-targets --all-features -- -D warnings`     |
| test       | `cargo test --all-targets --all-features`                      |
| doc        | `cargo doc --no-deps` with `RUSTDOCFLAGS=-D warnings`          |
| deny       | `cargo deny check` (advisories, licenses, bans, sources)       |
| npm audit  | `npm audit` (the Husky dependency)                             |
| shellcheck | every script in `scripts/` and the hooks in `.husky/`          |
| actionlint | the GitHub Actions workflows                                   |

### Hooks

[Husky](https://typicode.github.io/husky/) installs the hooks in `.husky/`
(`npm ci` runs its `prepare` script, which sets `core.hooksPath`):

- `pre-commit`: fmt and clippy.
- `commit-msg`: the commit message rules below.
- `pre-push`: the message rules for every commit being pushed, then
  `scripts/ci.sh`.

Skip them once with `HUSKY=0`.

### Hooks under jj

jj runs no Git hooks by itself (measured on jj 0.46: neither `jj commit` nor
`jj git push` triggers one, and an alias cannot override a built-in command).
On the maintainer's machine a wrapper in front of `jj` runs the installed hooks
the way Git would:

| jj command        | Hooks                                                   |
|-------------------|---------------------------------------------------------|
| `jj commit`       | `pre-commit`, then `commit-msg`                          |
| `jj describe`     | `pre-commit`, then `commit-msg` (not when clearing it)   |
| `jj git push`     | `pre-push`, with the same stdin of refs Git would pass   |

A message written in the editor is checked after the command; if it is
rejected, the operation is reverted and the message is kept in
`.git/JJ_EDITMSG`. `jj squash -m` and `jj split -m` have no hook, so their
messages are checked at `pre-push`. Skip once with `JJ_NO_VERIFY=1`.

Without that wrapper, run `scripts/ci.sh` by hand before pushing. Either way,
CI checks the message of every commit in a pull request.

## Commits

- [Conventional Commits](https://www.conventionalcommits.org/):
  `<type>(<scope>)?: <description>`, with type one of `feat`, `fix`, `docs`,
  `style`, `refactor`, `perf`, `test`, `build`, `ci`, `chore`, `revert`.
- Subject up to 72 characters, then a blank line, then the body (the why).
- No tool attribution (`Co-Authored-By` of an AI tool, generated-by footers),
  in commits, pull requests or issues.
- One logical change per commit.

## Changelog

`CHANGELOG.md` follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).
A change that alters user-visible behavior adds its entry under
`## [Unreleased]` in the same commit. A release moves those entries under the
new version.

## Code

- **English** everywhere: identifiers, comments, docs, commit messages.
- **No `unsafe`** (`unsafe_code = "forbid"`).
- **No `unwrap()` outside tests.** Propagate the error, or use `expect` with a
  message that says why it cannot fail.
- **Lints are not silenced to pass.** An `#[allow]` or `#[expect]` carries a
  comment with the reason; prefer `#[expect]`, which fails once the lint no
  longer fires.
- **Comments explain why**, not what the code already says.
- **New behavior comes with a test**; a bug fix starts with a test that fails
  without the fix.

## Dependencies

- Each new dependency is justified in the commit that adds it: what it does
  that the standard library or an existing dependency does not.
- Its license must pass `deny.toml`. A license is added to the allow list only
  after checking it, never to make the gate pass.
- Git dependencies are denied unless listed in `deny.toml` under `allow-git`.
- `Cargo.lock` is committed, and every gate runs with `--locked`.

## Secrets and configuration

- Nothing secret is committed. A configuration file with secrets or
  infrastructure details is gitignored and has a committed `.example` twin with
  placeholder values (`.env.example`, `config/deploy.env.example`).

## Documentation

- `README.md` is for users: the problem and who it is for, then how to install
  and use it.
- `docs/` is for contributors: stack, architecture, decisions.
