// Each test file compiles this module on its own and uses part of it, so
// what one file leaves unused is not dead code. `expect` would fail in the
// files that do use it.
#![allow(dead_code)]

pub mod fake_relay;
