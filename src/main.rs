//! HTML Game Booster - makes HTML games (Twine: SugarCube and Harlowe) load much faster.
//!
//! Drag game .html files (or game folders) onto HTML Game Booster.exe, or double-click it
//! and pick the files. Each game gets a "<game> - Boosted.html" copy with the in-game
//! script, and a "<game> - Turbo.bat" launcher that opens it through the Turbo Engine.
//!
//! Modes:
//!   html-game-booster [game.html | folder]...   boost games (no arguments: pick files)
//!   html-game-booster --engine <game.html> [--no-open]   run the Turbo Engine for a game
//!   html-game-booster --make-paste [folder]    write "Copy Paste Code.txt"
#![windows_subsystem = "windows"]

mod boost;
mod engine;
mod link;
mod refs;
mod shrink;
mod win;

use std::io::Write;
use std::path::{Path, PathBuf};

fn main() {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    match args.first().and_then(|a| a.to_str()) {
        Some("--engine") => engine_main(&args[1..]),
        Some("--make-paste") => paste_main(args.get(1).map(PathBuf::from)),
        Some("--version") => {
            win::console();
            println!("HTML Game Booster {}", env!("CARGO_PKG_VERSION"));
        }
        _ => boost_main(args.iter().map(PathBuf::from).collect()),
    }
}

fn engine_main(args: &[std::ffi::OsString]) {
    let open = !args.iter().any(|a| a == "--no-open");
    let games: Vec<&std::ffi::OsString> = args.iter().filter(|a| !a.to_string_lossy().starts_with("--")).collect();
    if games.len() != 1 || !Path::new(games[0]).is_file() {
        win::message_box("The Turbo Engine needs one game file.\n\nStart games with their \"- Turbo.bat\" launcher, or boost the game again.");
        std::process::exit(1);
    }
    let game = Path::new(games[0]);
    let game = std::path::absolute(game).unwrap_or_else(|_| game.to_path_buf());
    engine::run(&game, open);
}

fn paste_main(folder: Option<PathBuf>) {
    win::console();
    let folder = folder.unwrap_or_else(|| PathBuf::from("."));
    match boost::paste_file() {
        Ok(text) => {
            let path = folder.join("Copy Paste Code.txt");
            match std::fs::write(&path, &text) {
                Ok(()) => println!("Wrote {} ({:.1} KB)", path.display(), text.len() as f64 / 1024.0),
                Err(e) => {
                    eprintln!("Couldn't write {}: {e}", path.display());
                    std::process::exit(1);
                }
            }
        }
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}

fn boost_main(paths: Vec<PathBuf>) {
    win::dpi_aware();
    let own_console = win::console();
    let paths = if paths.is_empty() { win::pick_files() } else { paths };
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("HTML Game Booster.exe"));
    let script = boost::script_block();
    let mut count = 0;
    for game in boost::expand(&paths) {
        println!("Boosting {} ... (big games can take a minute the first time)", game.file_name().unwrap_or_default().to_string_lossy());
        match boost::boost(&game, &script, &exe) {
            Ok(done) => {
                println!("Boosted: {}", done.out.display());
                let copies = &done.copies;
                if !copies.made.is_empty() {
                    println!("  lighter copies of {} oversized pictures, using {:.1} MB of disk", copies.made.len(), copies.bytes as f64 / 1048576.0);
                }
                if copies.full {
                    println!("  the folder reached its limit ({:.0} MB on this drive): the other pictures use the originals", copies.limit as f64 / 1048576.0);
                }
                if !done.twine {
                    let name = game.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    println!("  note: {name} is not a Twine game - only instant video start will help.");
                }
                count += 1;
            }
            Err(e) => println!("Failed:  {} - {e}", game.display()),
        }
    }
    if count > 0 {
        println!("\nDone. Double-click the '... - Turbo.bat' file(s) to play. Press Alt+B in game for the booster panel.");
        println!("Keep HTML Game Booster.exe where it is: the Turbo launchers point at it. If you move it, boost the games again.");
    } else {
        println!("No HTML files were boosted.");
    }
    if own_console {
        print!("\nPress Enter to close.");
        let _ = std::io::stdout().flush();
        let _ = std::io::stdin().read_line(&mut String::new());
    }
}
