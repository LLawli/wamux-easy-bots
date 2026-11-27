//! Finding and loading bot files from the paths given on the command line.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::contract::model::{Action, Condition, Handler};
use crate::contract::parse;
use crate::contract::template::Template;
use crate::runtime::LoadedBot;

/// Every `.kdl` file under `paths`: a file as given, a directory searched
/// recursively, in name order.
pub fn bot_files(paths: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    for path in paths {
        if path.is_dir() {
            collect(path, &mut files).map_err(|e| format!("{}: {e}", path.display()))?;
        } else if path.is_file() {
            files.push(path.clone());
        } else {
            return Err(format!("{}: no such file or directory", path.display()));
        }
    }
    Ok(files)
}

fn collect(dir: &Path, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)?
        .map(|e| e.map(|e| e.path()))
        .collect::<Result<_, _>>()?;
    entries.sort();
    for entry in entries {
        if entry.is_dir() {
            collect(&entry, files)?;
        } else if entry.extension().is_some_and(|e| e == "kdl") {
            files.push(entry);
        }
    }
    Ok(())
}

/// Loads every file, reporting every problem as `path:line:col: message`.
/// Two bots with the same name are an error: the name keys their stores.
pub fn load(files: &[PathBuf]) -> Result<Vec<LoadedBot>, Vec<String>> {
    let mut bots = Vec::new();
    let mut problems = Vec::new();
    let mut names: BTreeMap<String, PathBuf> = BTreeMap::new();
    for file in files {
        let shown = file.display().to_string();
        let source = match std::fs::read_to_string(file) {
            Ok(source) => source,
            Err(e) => {
                problems.push(format!("{shown}: {e}"));
                continue;
            }
        };
        match parse(&source) {
            Ok(bot) => {
                if let Some(first) = names.insert(bot.name.clone(), file.clone()) {
                    problems.push(format!(
                        "{shown}: bot `{}` is also in {}; each bot needs its own name",
                        bot.name,
                        first.display()
                    ));
                    continue;
                }
                let dir = file
                    .parent()
                    .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
                bots.push(LoadedBot { bot, dir });
            }
            Err(errors) => problems.extend(errors.iter().map(|e| e.render(&shown, &source))),
        }
    }
    if problems.is_empty() {
        Ok(bots)
    } else {
        Err(problems)
    }
}

/// A problem with a bot's scripts, found without running them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptProblem {
    /// An error stops the bot from starting; a warning only says so.
    pub error: bool,
    pub message: String,
}

/// Extensions of files given to an interpreter (`python3 media.py`).
const SCRIPT_EXTENSIONS: &[&str] = &["py", "sh", "bash", "js", "mjs", "rb", "pl", "php", "lua"];

/// Checks every program a bot runs (`forward`, `run`, `if run`): a relative
/// one (`./x.sh`) must exist in the bot's directory and be executable; a bare
/// one (`python3`) should be in `PATH`; a script file given to it should
/// exist. A program written with placeholders is checked when it runs.
pub fn script_problems(loaded: &LoadedBot) -> Vec<ScriptProblem> {
    let mut argvs: Vec<&[Template]> = Vec::new();
    match &loaded.bot.handler {
        Some(Handler::Forward(f)) => argvs.push(&f.script.argv),
        Some(Handler::Commands(c)) => c
            .commands
            .iter()
            .for_each(|c| block_scripts(&c.body, &mut argvs)),
        Some(Handler::Flow(block)) => block_scripts(block, &mut argvs),
        None => {}
    }
    loaded
        .bot
        .on
        .iter()
        .for_each(|h| block_scripts(&h.body, &mut argvs));
    let mut problems: Vec<ScriptProblem> = Vec::new();
    if makes_stickers(&loaded.bot) && !crate::sticker::ffmpeg_available() {
        problems.push(ScriptProblem {
            error: false,
            message: format!(
                "bot `{}`: `sticker` needs ffmpeg, and it is not installed: every sticker will fail",
                loaded.bot.name
            ),
        });
    }
    for argv in argvs {
        for problem in program_problems(argv, &loaded.dir) {
            let message = format!("bot `{}`: {}", loaded.bot.name, problem.message);
            if !problems.iter().any(|p| p.message == message) {
                problems.push(ScriptProblem { message, ..problem });
            }
        }
    }
    problems
}

/// Whether any of the bot's handlers has a `sticker`.
fn makes_stickers(bot: &crate::contract::Bot) -> bool {
    fn any(block: &[Action]) -> bool {
        block.iter().any(|action| match action {
            Action::Sticker { .. } => true,
            Action::If {
                branches,
                otherwise,
            } => branches.iter().any(|(_, b)| any(b)) || otherwise.as_deref().is_some_and(any),
            Action::While { body, .. } | Action::For { body, .. } => any(body),
            Action::Try { body, catch } => any(body) || catch.as_deref().is_some_and(any),
            _ => false,
        })
    }
    let handler = match &bot.handler {
        Some(Handler::Commands(c)) => c.commands.iter().any(|c| any(&c.body)),
        Some(Handler::Flow(block)) => any(block),
        Some(Handler::Forward(_)) | None => false,
    };
    handler || bot.on.iter().any(|h| any(&h.body))
}

fn block_scripts<'a>(block: &'a [Action], out: &mut Vec<&'a [Template]>) {
    for action in block {
        match action {
            Action::Run { script, .. } => out.push(&script.argv),
            Action::If {
                branches,
                otherwise,
            } => {
                for (condition, body) in branches {
                    condition_scripts(condition, out);
                    block_scripts(body, out);
                }
                if let Some(body) = otherwise {
                    block_scripts(body, out);
                }
            }
            Action::While {
                condition, body, ..
            } => {
                condition_scripts(condition, out);
                block_scripts(body, out);
            }
            Action::For { body, .. } => block_scripts(body, out),
            Action::Try { body, catch } => {
                block_scripts(body, out);
                if let Some(catch) = catch {
                    block_scripts(catch, out);
                }
            }
            _ => {}
        }
    }
}

fn condition_scripts<'a>(condition: &'a Condition, out: &mut Vec<&'a [Template]>) {
    match condition {
        Condition::Run(argv) => out.push(argv),
        Condition::All(all) | Condition::Any(all) | Condition::None(all) => {
            for c in all {
                condition_scripts(c, out);
            }
        }
        Condition::Compare { .. } | Condition::Stored { .. } | Condition::Admin { .. } => {}
    }
}

fn program_problems(argv: &[Template], dir: &Path) -> Vec<ScriptProblem> {
    let Some(program) = argv.first().and_then(Template::as_literal) else {
        return Vec::new();
    };
    let error = |message: String| ScriptProblem {
        error: true,
        message,
    };
    let warning = |message: String| ScriptProblem {
        error: false,
        message,
    };
    if program.contains('/') {
        let path = dir.join(&program);
        return match std::fs::metadata(&path) {
            Err(_) => vec![error(format!(
                "`{program}` does not exist (looked in {})",
                dir.display()
            ))],
            Ok(meta) if !is_executable(&meta) => {
                vec![error(format!(
                    "`{program}` is not executable (chmod +x {program})"
                ))]
            }
            Ok(_) => Vec::new(),
        };
    }
    let mut problems = Vec::new();
    if !in_path(&program) {
        problems.push(warning(format!(
            "`{program}` is not in this PATH; the bots' service must find it in its own"
        )));
    }
    if let Some(file) = argv.get(1).and_then(Template::as_literal)
        && Path::new(&file)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| SCRIPT_EXTENSIONS.contains(&e))
        && !dir.join(&file).exists()
    {
        problems.push(warning(format!(
            "`{file}`, given to `{program}`, does not exist in {}",
            dir.display()
        )));
    }
    problems
}

fn is_executable(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.is_file() && meta.permissions().mode() & 0o111 != 0
}

fn in_path(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path)
            .any(|dir| std::fs::metadata(dir.join(program)).is_ok_and(|meta| is_executable(&meta)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn examples() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("examples")
    }

    #[test]
    fn finds_the_bot_files_of_a_directory_tree() {
        let files = bot_files(&[examples()]).unwrap();
        let names: Vec<_> = files
            .iter()
            .map(|f| f.strip_prefix(examples()).unwrap().display().to_string())
            .collect();
        assert_eq!(names, ["cadastro-rpg/bot.kdl", "cadastro-script/bot.kdl"]);
    }

    #[test]
    fn loads_with_each_bot_in_its_own_directory() {
        let bots = load(&bot_files(&[examples()]).unwrap()).unwrap();
        assert_eq!(bots.len(), 2);
        assert!(bots[0].dir.ends_with("examples/cadastro-rpg"));
    }

    #[test]
    fn the_same_name_twice_is_refused() {
        let file = examples().join("cadastro-rpg/bot.kdl");
        let problems = load(&[file.clone(), file]).unwrap_err();
        assert!(
            problems[0].contains("bot `cadastro-rpg` is also in"),
            "{problems:?}"
        );
    }

    #[test]
    fn a_missing_path_is_named() {
        let err = bot_files(&[PathBuf::from("/nao/existe.kdl")]).unwrap_err();
        assert_eq!(err, "/nao/existe.kdl: no such file or directory");
    }
}

#[cfg(test)]
mod script_tests {
    use super::*;

    fn loaded(dir: &Path, body: &str) -> LoadedBot {
        let source = format!(
            "bot \"b\" {{ account \"a\"; listen {{ dm }}; commands {{ command \"c\" {{ {body} }} }} }}"
        );
        LoadedBot {
            bot: parse(&source).unwrap(),
            dir: dir.to_path_buf(),
        }
    }

    fn dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wamux-easy-bots-load-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_missing_or_non_executable_script_is_an_error() {
        let dir = dir();
        let messages = |bot: &LoadedBot| -> Vec<(bool, String)> {
            script_problems(bot)
                .into_iter()
                .map(|p| (p.error, p.message))
                .collect()
        };
        let missing = loaded(&dir, "run \"./nao.sh\"");
        assert!(messages(&missing)[0].0);
        assert!(
            messages(&missing)[0]
                .1
                .contains("`./nao.sh` does not exist")
        );

        std::fs::write(dir.join("parado.sh"), "#!/bin/sh\n").unwrap();
        let not_executable = loaded(&dir, "if run \"./parado.sh\" { stop }");
        assert!(messages(&not_executable)[0].1.contains("is not executable"));
    }

    #[test]
    fn a_missing_interpreter_or_script_file_is_a_warning() {
        let dir = dir();
        let bot = loaded(
            &dir,
            "run \"programa-que-nao-existe\"\nrun \"sh\" \"falta.py\"\nrun \"{{message.text}}\"",
        );
        let problems = script_problems(&bot);
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems.iter().all(|p| !p.error));
        assert!(problems[0].message.contains("not in this PATH"));
        assert!(problems[1].message.contains("`falta.py`, given to `sh`"));
    }

    #[test]
    fn the_examples_have_no_script_problems() {
        let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
        for bot in load(&bot_files(&[examples]).unwrap()).unwrap() {
            assert_eq!(script_problems(&bot), [], "{}", bot.bot.name);
        }
    }
}
