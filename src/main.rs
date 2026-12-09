//! Fallen Translate: a translation kit for Minecraft mods. The mod's `project.json` next to the binary names its repo,
//! files, fonts and resource pack; the texts are downloaded from the repo and cached.
//!
//! Run without arguments (double-click), it opens the editor in the browser. Power users:
//! `fallen-translate template|apply|status <locale> [--dir path]`.

mod project;
mod server;
mod sources;
mod workbook;
mod zip;

use std::env;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use project::Project;
use sources::Sources;
use workbook::Kit;

const USAGE: &str = "Usage: fallen-translate [--kit path] [--no-browser]
       fallen-translate template|apply|status <locale> [--dir path] [--kit path]
  template  create or update the workbooks, keeping what is filled
  apply     check the workbooks and build the resource pack
  status    show the progress and the problems left
Without a command it opens the editor in the browser. --kit points to the folder with project.json, fonts and ui
(default: the program's own folder); --dir to the workbooks (default: the work folder project.json names).";

fn main() -> ExitCode {
    let arguments: Vec<String> = env::args().skip(1).collect();
    let editor = !matches!(arguments.first().map(String::as_str), Some("template" | "apply" | "status"));
    match run(&arguments, editor) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(message) => {
            eprintln!("{message}");
            // A double-clicked console window would close before the message can be read.
            if editor {
                print!("\nPress Enter to close");
                io::stdout().flush().ok();
                io::stdin().lock().read_line(&mut String::new()).ok();
            }
            ExitCode::FAILURE
        }
    }
}

fn run(arguments: &[String], editor: bool) -> Result<bool, String> {
    let mut kit = None;
    let mut dir = None;
    let mut open_browser = true;
    let mut positional = Vec::new();
    let mut rest = arguments.iter();
    while let Some(argument) = rest.next() {
        match argument.as_str() {
            "--kit" => kit = Some(PathBuf::from(rest.next().ok_or(USAGE)?)),
            "--dir" => dir = Some(PathBuf::from(rest.next().ok_or(USAGE)?)),
            "--no-browser" => open_browser = false,
            _ => positional.push(argument.as_str()),
        }
    }
    let kit = match kit {
        Some(kit) => kit,
        None => env::current_exe().map_err(|error| format!("Cannot find the program's own folder: {error}"))?.parent().map(PathBuf::from).unwrap_or_default(),
    };
    let project = Project::load(&kit)?;
    if editor {
        if !positional.is_empty() || dir.is_some() {
            return Err(USAGE.to_string());
        }
        println!("Downloading the texts from github.com/{}/{}...", project.repo.owner, project.repo.name);
        let sources = Sources::sync(&project, &kit)?;
        if let Some(error) = &sources.status.error {
            println!("Offline, working from the saved copy: {error}");
        }
        server::serve(kit, project, sources, open_browser)?;
        return Ok(true);
    }
    let [command, locale] = positional.as_slice() else { return Err(USAGE.to_string()) };
    let locale = locale_code(locale)?;
    if locale == project.source {
        return Err(format!("{locale} is the original text, there is nothing to translate."));
    }
    let sources = Sources::sync(&project, &kit)?;
    if let Some(error) = &sources.status.error {
        eprintln!("Offline, working from the saved copy: {error}");
    }
    let dir = dir.unwrap_or_else(|| kit.join(&project.work_folder));
    let workbooks = Kit { project: &project, sources: &sources, dir, locale };
    match *command {
        "template" => workbooks.write_template().map(|_| true),
        "apply" => apply(&workbooks),
        _ => workbooks.status(&kit),
    }
}

fn apply(workbooks: &Kit) -> Result<bool, String> {
    match workbooks.build()? {
        Err(problems) => {
            println!("Not built, fix these first:");
            for problem in problems {
                println!("  {}", problem.text);
            }
            Ok(false)
        }
        Ok(None) => {
            println!("Nothing is translated yet, so there is no resource pack to build.");
            Ok(true)
        }
        Ok(Some(built)) => {
            println!("{}: {} keys, {} phrases. Put it into the resourcepacks folder of Minecraft.", built.path.display(), built.keys, built.lines);
            Ok(true)
        }
    }
}

/// A Minecraft language code like de_de or pt_br, lowercased.
fn locale_code(text: &str) -> Result<String, String> {
    let code = text.trim().to_lowercase();
    let valid = !code.is_empty() && code.split('_').count() <= 2 && code.split('_').all(|part| (2..=4).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_lowercase()));
    if !valid {
        return Err(format!("\"{}\" is not a Minecraft language code. It looks like de_de or pt_br: Options > Language shows it.", text.trim()));
    }
    Ok(code)
}
