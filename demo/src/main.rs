//! `demo` — a cram consumer app.
//!
//! It bundles two GUI applications (galculator, thunar) into one cram artifact
//! and launches them by name. `cram-runtime` puts every payload `bin/` on
//! `PATH`, so `Command::new("galculator")` resolves inside the artifact.

use std::process::{Command, ExitCode};

/// The GUI program a subcommand launches, if any.
fn program_for(subcommand: &str) -> Option<&'static str> {
    match subcommand {
        "calc" => Some("galculator"),
        "thunar" => Some("thunar"),
        _ => None,
    }
}

fn usage() -> &'static str {
    "demo — launch a bundled GUI app

USAGE:
    demo <command> [args...]

COMMANDS:
    calc      launch galculator
    thunar    launch thunar
    help      show this message"
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    match args.next() {
        Some(cmd) if cmd == "help" || cmd == "-h" || cmd == "--help" => {
            println!("{}", usage());
            ExitCode::SUCCESS
        }
        Some(cmd) => match program_for(&cmd) {
            Some(program) => launch(program, args),
            None => {
                eprintln!("demo: unknown command `{cmd}`\n\n{}", usage());
                ExitCode::FAILURE
            }
        },
        None => {
            eprintln!("{}", usage());
            ExitCode::FAILURE
        }
    }
}

#[cfg(unix)]
fn launch(program: &str, args: impl Iterator<Item = String>) -> ExitCode {
    use std::os::unix::process::CommandExt;
    // `exec` only returns on failure; on success it replaces this process.
    let err = Command::new(program).args(args).exec();
    eprintln!("demo: failed to launch `{program}`: {err}");
    ExitCode::FAILURE
}

#[cfg(not(unix))]
fn launch(program: &str, args: impl Iterator<Item = String>) -> ExitCode {
    match Command::new(program).args(args).status() {
        Ok(status) => ExitCode::from(status.code().unwrap_or(1) as u8),
        Err(err) => {
            eprintln!("demo: failed to launch `{program}`: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_subcommands_to_gui_apps() {
        assert_eq!(program_for("calc"), Some("galculator"));
        assert_eq!(program_for("thunar"), Some("thunar"));
        assert_eq!(program_for("nope"), None);
    }
}
