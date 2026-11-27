//! The command line, as a person uses it.

use std::path::Path;
use std::process::Command;

fn cli(args: &[&str]) -> (bool, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_wamux-easy-bots"))
        .args(args)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

#[test]
fn check_accepts_the_examples() {
    let (ok, stdout, _) = cli(&["check", "examples"]);
    assert!(ok);
    assert!(stdout.contains("ok: cadastro-rpg"), "{stdout}");
    assert!(stdout.contains("ok: cadastro-script"), "{stdout}");
}

#[test]
fn check_points_at_each_problem() {
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join("quebrado.kdl");
    std::fs::write(&file, "bot \"b\" {\n    account \"a\"\n    listen { dm }\n    commands { command \"c\" { repy \"x\" } }\n}\n").unwrap();
    let (ok, _, stderr) = cli(&["check", file.to_str().unwrap()]);
    assert!(!ok);
    assert!(
        stderr.contains("quebrado.kdl:4:30: `repy` does not belong here (did you mean `reply`?)"),
        "{stderr}"
    );
}

#[test]
fn run_without_wamux_says_where_it_looked() {
    let socket = Path::new(env!("CARGO_TARGET_TMPDIR")).join("sem-wamux.sock");
    let db = Path::new(env!("CARGO_TARGET_TMPDIR")).join("cli-run.sqlite");
    let (ok, stdout, stderr) = cli(&[
        "run",
        "examples",
        "--socket",
        socket.to_str().unwrap(),
        "--db",
        db.to_str().unwrap(),
    ]);
    assert!(!ok);
    let said = format!("{stdout}{stderr}");
    assert!(said.contains("sem-wamux.sock"), "{said}");
}

#[test]
fn accounts_without_wamux_says_where_it_looked() {
    let socket = Path::new(env!("CARGO_TARGET_TMPDIR")).join("sem-wamux-accounts.sock");
    let (ok, _, stderr) = cli(&["accounts", "--socket", socket.to_str().unwrap()]);
    assert!(!ok);
    assert!(stderr.contains("sem-wamux-accounts.sock"), "{stderr}");
}

#[test]
fn check_finds_a_script_that_is_not_there() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("sem-script");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("bot.kdl"),
        "bot \"b\" {\n    account \"a\"\n    listen { dm }\n    commands { command \"c\" { run \"./sumiu.sh\" } }\n}\n",
    )
    .unwrap();
    let (ok, stdout, stderr) = cli(&["check", dir.to_str().unwrap()]);
    assert!(!ok);
    assert!(
        stderr.contains("error: bot `b`: `./sumiu.sh` does not exist"),
        "{stderr}"
    );
    assert!(
        !stdout.contains("ok: b"),
        "a bot with an error is not ok: {stdout}"
    );
}

#[test]
fn check_warns_when_stickers_have_no_ffmpeg() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("cli-sticker");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("bot.kdl"),
        "bot \"fig\" {\n    account \"a\"\n    listen { dm }\n    commands { command \"fig\" { sticker } }\n}\n",
    )
    .unwrap();
    let empty = Path::new(env!("CARGO_TARGET_TMPDIR")).join("cli-no-programs");
    std::fs::create_dir_all(&empty).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_wamux-easy-bots"))
        .args(["check", dir.to_str().unwrap()])
        .env("PATH", &empty)
        .output()
        .unwrap();
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.status.success(), "a warning does not fail: {said}");
    assert!(
        said.contains("`sticker` needs ffmpeg, and it is not installed"),
        "{said}"
    );

    let (ok, stdout, stderr) = cli(&["check", dir.to_str().unwrap()]);
    assert!(ok);
    assert!(
        !format!("{stdout}{stderr}").contains("ffmpeg"),
        "with ffmpeg there is no warning"
    );
}
