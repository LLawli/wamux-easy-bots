# wamux-easy-bots

The project rules are in [CONTRIBUTING.md](CONTRIBUTING.md); follow them.

- Run `scripts/ci.sh` and see `CI PASSED` before calling a change done.
- Update `## [Unreleased]` in `CHANGELOG.md` in the same change when
  user-visible behavior changes.
- Commit as the work goes, without waiting to be asked: each logical change
  becomes its own commit once `scripts/ci.sh` passes for it. Pushing still
  waits for the user.
- Version control is jj (colocated). The Husky hooks run under jj through the
  jj wrapper (CONTRIBUTING.md, "Hooks under jj"): a `jj commit` or
  `jj describe` runs fmt and clippy and checks the message, and a
  `jj git push` runs the whole CI first. A rejected command is a gate failing,
  not a tool error: fix the cause, never bypass it with `JJ_NO_VERIFY` or
  `HUSKY=0` unless the user asks.
