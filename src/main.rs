//! SigmaOS-nsswitch — CLI over the persistent nsswitch-item store.
//!
//! Commands:
//!   nsswitch-item add <id> <name> [kind] [detail]
//!   nsswitch-item list
//!   event add <id> <subject> [detail] [timestamp]
//!   event list
//!   stats
//!
//! Store location: `--store PATH`, `$SIGMAOS_NSSWITCH_STORE`, else
//! `$XDG_STATE_HOME/sigmaos/nsswitch.db`.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use nsswitch::nssconf::{lookup, parse_nsswitch, render_database};
use nsswitch::{Event, Nsswitch, NsswitchItem};

fn fail(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("sigmaos-nsswitch: {msg}");
    ExitCode::FAILURE
}

fn usage() -> ! {
    eprintln!(
        "usage: sigmaos-nsswitch [--store PATH] <command>\n\
         \n\
         commands:\n\
         \x20 nsswitch-item add <id> <name> [kind] [detail]\n\
         \x20 nsswitch-item list\n\
         \x20 event add <id> <subject> [detail] [timestamp]\n\
         \x20 event list\n\
         \x20 stats\n\
         \x20 conf parse|query <db> [file]  — /etc/nsswitch.conf tools"
    );
    std::process::exit(2);
}

fn store_path(args: &[String]) -> Result<(PathBuf, Vec<String>), ExitCode> {
    let mut path = std::env::var("SIGMAOS_NSSWITCH_STORE")
        .map(PathBuf::from)
        .ok()
        .or_else(|| {
            std::env::var("XDG_STATE_HOME")
                .ok()
                .map(|d| PathBuf::from(d).join("sigmaos/nsswitch.db"))
        })
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .map(|h| PathBuf::from(h).join(".local/state/sigmaos/nsswitch.db"))
        })
        .unwrap_or_else(|| PathBuf::from("nsswitch.db"));
    let mut rest = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--store" {
            match it.next() {
                Some(p) => path = PathBuf::from(p),
                None => return Err(fail("--store requires a path")),
            }
        } else {
            rest.push(a.clone());
        }
    }
    Ok((path, rest))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        usage();
    }
    let (path, rest) = match store_path(&args) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let mut store = match Nsswitch::load_from(&path) {
        Ok(s) => s,
        Err(e) => return fail(format!("cannot load {}: {e}", path.display())),
    };
    let (cmd, rest) = match rest.split_first() {
        Some((c, sub)) => (c.as_str(), sub),
        None => usage(),
    };

    // nsswitch.conf inspection commands operate on a real config file,
    // independent of the item/event store.
    if cmd == "conf" {
        return conf_command(rest);
    }

    let mut dirty = false;
    match cmd {
        "nsswitch-item" => match rest.first().map(String::as_str) {
            Some("add") => {
                let (id, name) = match (rest.get(1), rest.get(2)) {
                    (Some(i), Some(n)) => (i.clone(), n.clone()),
                    _ => usage(),
                };
                let kind = rest.get(3).cloned().unwrap_or_else(|| "default".into());
                let detail = rest.get(4).cloned().unwrap_or_default();
                match store.add_nsswitch_item(NsswitchItem {
                    id,
                    name,
                    kind,
                    detail,
                }) {
                    Ok(()) => dirty = true,
                    Err(e) => return fail(e),
                }
            }
            Some("list") => {
                for it in store.nsswitch_items() {
                    println!("{}\t{}\t{}\t{}", it.id, it.name, it.kind, it.detail);
                }
            }
            _ => usage(),
        },
        "event" => match rest.first().map(String::as_str) {
            Some("add") => {
                let (id, subject) = match (rest.get(1), rest.get(2)) {
                    (Some(i), Some(s)) => (i.clone(), s.clone()),
                    _ => usage(),
                };
                let detail = rest.get(3).cloned().unwrap_or_default();
                let timestamp = match rest.get(4) {
                    Some(t) => match t.parse::<u64>() {
                        Ok(v) => v,
                        Err(_) => return fail(format!("invalid timestamp: {t}")),
                    },
                    None => now(),
                };
                match store.add_event(Event {
                    id,
                    subject,
                    detail,
                    timestamp,
                }) {
                    Ok(()) => dirty = true,
                    Err(e) => return fail(e),
                }
            }
            Some("list") => {
                for e in store.events() {
                    println!("{}\t{}\t{}\t{}", e.id, e.subject, e.timestamp, e.detail);
                }
            }
            _ => usage(),
        },
        "stats" => {
            println!("nsswitch-items: {}", store.nsswitch_item_count());
            println!("events: {}", store.event_count());
        }
        _ => usage(),
    }

    if dirty {
        if let Err(e) = store.save_to(&path) {
            return fail(format!("cannot save {}: {e}", path.display()));
        }
    }
    ExitCode::SUCCESS
}

fn conf_usage() -> ! {
    eprintln!(
        "usage: sigmaos-nsswitch conf <command> [file]\n\
         \n\
         commands:\n\
         \x20 parse [file]   — parse and re-render nsswitch.conf (default /etc/nsswitch.conf)\n\
         \x20 query <db> [file] — show service order for one database"
    );
    std::process::exit(2);
}

fn conf_command(args: &[String]) -> ExitCode {
    let (sub, rest) = match args.split_first() {
        Some((c, r)) => (c.as_str(), r),
        None => conf_usage(),
    };
    let default = "/etc/nsswitch.conf".to_string();
    match sub {
        "parse" => {
            let file = rest.first().unwrap_or(&default);
            let text = match std::fs::read_to_string(file) {
                Ok(t) => t,
                Err(e) => return fail(format!("cannot read {file}: {e}")),
            };
            match parse_nsswitch(&text) {
                Ok(dbs) => {
                    for db in &dbs {
                        println!("{}", render_database(db));
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "query" => {
            let (db_name, file) = match rest.split_first() {
                Some((d, f)) => (d.as_str(), f.first().unwrap_or(&default)),
                None => conf_usage(),
            };
            let text = match std::fs::read_to_string(file) {
                Ok(t) => t,
                Err(e) => return fail(format!("cannot read {file}: {e}")),
            };
            match parse_nsswitch(&text) {
                Ok(dbs) => match lookup(&dbs, db_name) {
                    Some(db) => {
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
                            println!("{} {}", svc.name, acts.join(" "));
                        }
                        ExitCode::SUCCESS
                    }
                    None => fail(format!("database {db_name:?} not in {file}")),
                },
                Err(e) => fail(e),
            }
        }
        _ => conf_usage(),
    }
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
