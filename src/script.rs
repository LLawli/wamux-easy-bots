//! Runs a bot's script as a child process (docs/contract.md, "Scripts").
//!
//! Never through a shell: each argument goes to the program as it is, so a
//! message can never become a command.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use crate::flow::{ScriptCall, ScriptResult};

/// Output beyond this is dropped: a runaway script must not take the
/// process's memory with it.
const MAX_OUTPUT: u64 = 1024 * 1024;

/// What a script gets besides its arguments.
#[derive(Debug, Clone, Default)]
pub struct Setting {
    /// The bot file's directory: where the script runs, and what a relative
    /// program path (`./pode-sair.sh`) is relative to.
    pub dir: PathBuf,
    pub env: Vec<(String, String)>,
    /// The event as JSON, written to stdin.
    pub stdin: String,
}

pub async fn run(call: &ScriptCall, setting: &Setting) -> Result<ScriptResult, String> {
    let Some((program, args)) = call.argv.split_first() else {
        return Err("`run` has no program".into());
    };
    let mut child = Command::new(program_path(program, &setting.dir))
        .args(args)
        .current_dir(&setting.dir)
        .envs(setting.env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("cannot start `{program}`: {e}"))?;

    let mut stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let input = setting.stdin.clone();
    let feed = async move {
        if let Some(stdin) = stdin.as_mut() {
            // A script that never reads stdin closes it; that is not an error.
            let _ = stdin.write_all(input.as_bytes()).await;
        }
        drop(stdin);
    };
    let finished = async {
        let ((), out, err, status) =
            tokio::join!(feed, read_all(stdout), read_all(stderr), child.wait());
        (out, err, status)
    };
    match tokio::time::timeout(call.timeout, finished).await {
        Ok((stdout, stderr, status)) => {
            let status = status.map_err(|e| format!("`{program}` could not be waited for: {e}"))?;
            Ok(ScriptResult {
                status: status.code(),
                stdout,
                stderr,
            })
        }
        // Dropping the child kills it (`kill_on_drop`).
        Err(_) => Ok(ScriptResult {
            status: None,
            stdout: String::new(),
            stderr: format!("killed after {}", seconds(call.timeout)),
        }),
    }
}

/// `./x.sh` and `bin/x` are relative to the bot's directory; a bare name
/// (`python3`) is looked up in `PATH`. The standard library leaves a relative
/// program with `current_dir` unspecified, so the path is made explicit.
fn program_path(program: &str, dir: &Path) -> PathBuf {
    let path = Path::new(program);
    if path.is_relative() && program.contains('/') {
        dir.join(path)
    } else {
        path.to_path_buf()
    }
}

async fn read_all(pipe: Option<impl AsyncRead + Unpin>) -> String {
    let Some(pipe) = pipe else {
        return String::new();
    };
    let mut bytes = Vec::new();
    // A pipe that breaks mid-read leaves what was read; the exit status
    // tells whether the script succeeded.
    let mut kept = pipe.take(MAX_OUTPUT);
    let _ = kept.read_to_end(&mut bytes).await;
    // The rest is read and dropped: a script blocked on a full pipe would
    // otherwise never exit.
    let _ = tokio::io::copy(&mut kept.into_inner(), &mut tokio::io::sink()).await;
    String::from_utf8_lossy(&bytes).into_owned()
}

fn seconds(d: Duration) -> String {
    format!("{}s", d.as_secs_f32())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("wamux-easy-bots-script-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn setting() -> Setting {
        Setting {
            dir: dir(),
            env: vec![("WAMUX_TEXT".into(), "oi".into())],
            stdin: r#"{"event":"message"}"#.into(),
        }
    }

    fn call(argv: &[&str], timeout_ms: u64) -> ScriptCall {
        ScriptCall {
            argv: argv.iter().map(|s| (*s).to_owned()).collect(),
            timeout: Duration::from_millis(timeout_ms),
            vars: std::collections::BTreeMap::new(),
        }
    }

    #[tokio::test]
    async fn arguments_are_never_a_shell_line() {
        let result = run(
            &call(&["printf", "%s|", "a; echo injected", "$(id)"], 5000),
            &setting(),
        )
        .await
        .unwrap();
        assert_eq!(result.status, Some(0));
        assert_eq!(result.stdout, "a; echo injected|$(id)|");
    }

    #[tokio::test]
    async fn gets_the_event_on_stdin_and_in_the_environment() {
        let script = r#"read -r line; printf '%s %s' "$line" "$WAMUX_TEXT""#;
        let result = run(&call(&["sh", "-c", script], 5000), &setting())
            .await
            .unwrap();
        assert_eq!(result.stdout, r#"{"event":"message"} oi"#);
    }

    #[tokio::test]
    async fn exit_status_and_stderr() {
        let result = run(
            &call(&["sh", "-c", "echo motivo >&2; exit 3"], 5000),
            &setting(),
        )
        .await
        .unwrap();
        assert_eq!(result.status, Some(3));
        assert_eq!(result.stderr.trim(), "motivo");
    }

    #[tokio::test]
    async fn a_slow_script_is_killed() {
        let started = std::time::Instant::now();
        let result = run(&call(&["sleep", "10"], 200), &setting()).await.unwrap();
        assert_eq!(result.status, None);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn a_relative_program_is_found_in_the_bot_directory() {
        let setting = setting();
        let script = setting.dir.join("ola.sh");
        std::fs::write(&script, "#!/bin/sh\necho ola\n").unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
        std::fs::set_permissions(&script, perms).unwrap();
        let result = run(&call(&["./ola.sh"], 5000), &setting).await.unwrap();
        assert_eq!(result.stdout.trim(), "ola");
    }

    #[tokio::test]
    async fn output_is_capped() {
        let result = run(
            &call(&["head", "-c", "2000000", "/dev/zero"], 5000),
            &setting(),
        )
        .await
        .unwrap();
        assert_eq!(result.stdout.len() as u64, MAX_OUTPUT);
    }

    #[tokio::test]
    async fn a_missing_program_says_which() {
        let err = run(&call(&["./nao-existe.sh"], 5000), &setting())
            .await
            .unwrap_err();
        assert!(err.starts_with("cannot start `./nao-existe.sh`"), "{err}");
    }
}
