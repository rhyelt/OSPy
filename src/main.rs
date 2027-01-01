mod build;
mod compile;
mod elf;
mod error;
mod font;
mod project;
mod sign;
mod types;

use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut bits = Vec::new();
    args.retain(|a| match a.as_str() {
        "--64bit" => {
            bits.push(64);
            false
        }
        "--32bit" => {
            bits.push(32);
            false
        }
        _ => true,
    });
    let usage = "usage: ospy build|run ./folder/ [--64bit | --32bit]";
    let [command, folder] = args.as_slice() else {
        eprintln!("{usage}");
        return ExitCode::from(2);
    };
    if !matches!(command.as_str(), "build" | "run") || bits.len() > 1 || folder.starts_with('-') {
        eprintln!("{usage}");
        return ExitCode::from(2);
    }
    match build::build(Path::new(folder), bits.first().copied()) {
        Ok((report, qemu)) => {
            println!("{report}");
            if command == "build" {
                return ExitCode::SUCCESS;
            }
            match std::process::Command::new(&qemu[0]).args(&qemu[1..]).status() {
                Ok(status) if status.success() => ExitCode::SUCCESS,
                Ok(_) => ExitCode::FAILURE,
                Err(e) => {
                    eprintln!("ospy: BuildError: cannot run {}: {e}", qemu[0]);
                    ExitCode::FAILURE
                }
            }
        }
        Err(e) => {
            eprintln!("{}", e.render());
            ExitCode::FAILURE
        }
    }
}
