#![forbid(unsafe_code)]
//! SigmaOS-nsswitch CLI — /etc/nsswitch.conf management.
//!
//!   nss list [file]                    All databases, rendered
//!   nss get <db> [file]                Service chain for one database
//!   nss set <db> <services...> [--file F]   Replace/append a database line
//!   nss check [file]                   Validate file + missing databases
//!
//! Default file: /etc/nsswitch.conf or $SIGMAOS_NSSWITCH_CONF.
//! Services syntax: `files dns myhostname`, action rules as
//! `[SUCCESS=return]`, `[!UNAVAIL=continue]` tokens.

use std::path::PathBuf;
use std::process::ExitCode;

use nsswitch::{check, default_conf_path, get_db, list_dbs, render_all, set_db};

fn fail(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("sigmaos-nsswitch: {msg}");
    ExitCode::FAILURE
}

const USAGE: &str = "usage: sigmaos-nsswitch <command>\n\
         \n\
         commands:\n\
         \x20 list [file]\n\
         \x20 get <db> [file]\n\
         \x20 set <db> <services...> [--file F]\n\
         \x20 check [file]\n\
         \n\
         file defaults to /etc/nsswitch.conf or $SIGMAOS_NSSWITCH_CONF";

fn usage() -> ! {
    eprintln!("{USAGE}");
    std::process::exit(2);
}

fn help() -> ! {
    println!("{USAGE}");
    std::process::exit(0);
}

/// Extract `--file F`/`--conf F` (or positional file arg) from args.
fn resolve_file(args: &[String], positional: Option<&String>) -> PathBuf {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--file" || a == "--conf" || a == "-f" {
            if let Some(v) = it.next() {
                return PathBuf::from(v);
            }
        }
    }
    positional
        .map(PathBuf::from)
        .unwrap_or_else(default_conf_path)
}

fn status_name(s: nsswitch::nssconf::NssStatus) -> &'static str {
    use nsswitch::nssconf::NssStatus::*;
    match s {
        Success => "success",
        NotFound => "notfound",
        Unavail => "unavail",
        TryAgain => "tryagain",
    }
}

fn action_name(a: nsswitch::nssconf::NssAction) -> &'static str {
    use nsswitch::nssconf::NssAction::*;
    match a {
        Return => "return",
        Continue => "continue",
        Merge => "merge",
    }
}

fn print_db(db: &nsswitch::NssDatabase) {
    for svc in &db.services {
        let acts: Vec<String> = svc
            .actions
            .iter()
            .map(|a| {
                let bang = if a.negated { "!" } else { "" };
                format!(
                    "[{}{}={}]",
                    bang,
                    status_name(a.status),
                    action_name(a.action)
                )
            })
            .collect();
        if acts.is_empty() {
            println!("{}", svc.name);
        } else {
            println!("{} {}", svc.name, acts.join(" "));
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "-h" || a == "--help") {
        help();
    }
    match args[0].as_str() {
        "list" => {
            let file = resolve_file(&args[1..], args.get(1));
            match list_dbs(&file) {
                Ok(dbs) => {
                    print!("{}", render_all(&dbs));
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "get" => {
            let Some(db_name) = args.get(1) else {
                return fail("usage: get <db> [file]");
            };
            let file = resolve_file(&args[2..], args.get(2));
            match get_db(&file, db_name) {
                Ok(db) => {
                    println!("{}:", db.name);
                    print_db(&db);
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "set" => {
            let Some(db_name) = args.get(1) else {
                return fail("usage: set <db> <services...> [--file F]");
            };
            // Collect service tokens: everything after db name except
            // --file/--conf flag pairs.
            let mut services: Vec<String> = Vec::new();
            let mut file: Option<PathBuf> = None;
            let mut it = args[2..].iter();
            while let Some(a) = it.next() {
                if a == "--file" || a == "--conf" || a == "-f" {
                    file = it.next().map(PathBuf::from);
                } else {
                    services.push(a.clone());
                }
            }
            if services.is_empty() {
                return fail("set requires at least one service");
            }
            let file = file.unwrap_or_else(default_conf_path);
            match set_db(&file, db_name, &services.join(" ")) {
                Ok(()) => {
                    println!("{db_name} updated in {}", file.display());
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "check" => {
            let file = resolve_file(&args[1..], args.get(1));
            match check(&file) {
                Ok(notes) => {
                    for n in &notes {
                        println!("{n}");
                    }
                    println!("{}: ok", file.display());
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        _ => usage(),
    }
}
