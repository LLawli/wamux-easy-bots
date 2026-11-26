//! Finding and loading bot files from the paths given on the command line.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::contract::parse;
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
