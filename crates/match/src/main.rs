use rera21_match::{MAX_INPUT, Report, launch, list_profiles};
use std::env;
use std::fs::File;
use std::io::{self, Read, Write};
use std::process::ExitCode;

fn read_launch(source: impl Read, check_only: bool) -> Report {
    let mut input = Vec::new();
    match source.take((MAX_INPUT + 1) as u64).read_to_end(&mut input) {
        Ok(_) => launch(&input, check_only),
        Err(_) => Report::error(2, "input_unreadable", None),
    }
}

fn run() -> Report {
    let mut args = env::args_os().skip(1);
    let usage = || Report::error(2, "usage", None);
    let (Some(flag), Some(path)) = (args.next(), args.next()) else {
        return usage();
    };
    let check_only = match args.next() {
        Some(arg) if arg == "--check" => true,
        Some(_) => return usage(),
        None => false,
    };
    if flag != "--launch" || args.next().is_some() {
        return usage();
    }
    if path == "-" {
        return read_launch(io::stdin().lock(), check_only);
    }
    match File::open(path) {
        Ok(file) => read_launch(file, check_only),
        Err(_) => Report::error(2, "input_unreadable", None),
    }
}

fn main() -> ExitCode {
    if env::args_os().nth(1).is_some_and(|arg| arg == "--help") {
        eprintln!("rera21-match --launch <request.json|-> [--check]");
        eprintln!("rera21-match --list-profiles");
        return ExitCode::SUCCESS;
    }
    if env::args_os().skip(1).eq(["--list-profiles"]) {
        return if writeln!(io::stdout().lock(), "{}", list_profiles()).is_ok() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    let report = run();
    let mut output = io::stdout().lock();
    for event in report.events {
        if writeln!(output, "{event}").is_err() {
            return ExitCode::FAILURE;
        }
    }
    ExitCode::from(report.exit_code)
}
