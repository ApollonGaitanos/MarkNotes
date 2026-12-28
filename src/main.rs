//! MarkNotes: a small, local notes app for `.md` and `.txt` files.

mod app;
mod caret;
mod edit;
mod highlight;
mod home;
mod layout;
mod preview;
mod settings;
mod store;
mod theme;
mod ui;
#[cfg(test)]
mod ui_tests;
mod update;
mod window;

use std::path::PathBuf;

/// The name that people see. It may still change, so the program, its settings
/// and its folders keep `markdown-notes`, which nobody has to move.
pub const NAME: &str = "MarkNotes";

fn base_dir(var: &str, fallback: &str) -> PathBuf {
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::home_dir().map(|h| h.join(fallback)))
        .unwrap_or_else(std::env::temp_dir)
        .join("markdown-notes")
}

const USAGE: &str = "\
Usage: markdown-notes [FOLDER | FILE.md | FILE.txt]
       markdown-notes --version
       markdown-notes --check-update FOLDER   show a newer AppImage in FOLDER
       markdown-notes --update FOLDER         install it, after asking
       markdown-notes --rollback              go back to the version before it, after asking";

fn main() -> eframe::Result {
    let arg = std::env::args_os().nth(1);
    if arg.as_ref().is_some_and(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return Ok(());
    }
    if arg
        .as_ref()
        .is_some_and(|a| a.as_encoded_bytes().starts_with(b"--"))
    {
        let args: Vec<_> = std::env::args_os().skip(1).collect();
        let args: Vec<_> = args.iter().map(|a| a.to_string_lossy().into()).collect();
        let done = update::command(&args).unwrap_or_else(|| Err(USAGE.to_owned()));
        if let Err(why) = done {
            eprintln!("{why}");
            std::process::exit(1);
        }
        return Ok(());
    }
    let dirs = app::Dirs {
        settings: base_dir("XDG_CONFIG_HOME", ".config").join("settings.json"),
        recovery: base_dir("XDG_STATE_HOME", ".local/state").join("recovery"),
    };
    let window = settings::Settings::load(&dirs.settings).0.window;
    window::log(&format!("asking for {window}"));
    let options = eframe::NativeOptions {
        viewport: window
            .builder()
            .with_app_id("markdown-notes")
            .with_title(NAME),
        ..Default::default()
    };
    let result = eframe::run_native(
        NAME,
        options,
        Box::new(move |cc| {
            let arg = arg.map(PathBuf::from);
            Ok(Box::new(app::NotesApp::new(&cc.egui_ctx, dirs, arg)))
        }),
    );
    update::start_next();
    result
}
