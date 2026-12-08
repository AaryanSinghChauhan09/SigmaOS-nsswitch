#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-3.0-or-later
//! SigmaOS-nsswitch: /etc/nsswitch.conf management.
//!
//! [`nssconf`] parses the glibc name-service switch file; this module
//! adds file-level operations — list/get/set/check — that rewrite the
//! real file atomically while preserving comments and unrelated lines.

/// nsswitch.conf parser/renderer.
pub mod nssconf;

pub use nssconf::{
    lookup, parse_nsswitch, render_database, ActionRule, NssConfError, NssDatabase, NssService,
    KNOWN_DATABASES,
};

use std::fs;
use std::path::{Path, PathBuf};

/// Default system nsswitch.conf path (env-overridable).
pub fn default_conf_path() -> PathBuf {
    std::env::var("SIGMAOS_NSSWITCH_CONF")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/etc/nsswitch.conf"))
}

/// All databases in the file, in order.
pub fn list_dbs(path: &Path) -> Result<Vec<NssDatabase>, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    parse_nsswitch(&text).map_err(|e| e.to_string())
}

/// Services configured for one database.
pub fn get_db(path: &Path, name: &str) -> Result<NssDatabase, String> {
    let dbs = list_dbs(path)?;
    lookup(&dbs, name)
        .cloned()
        .ok_or_else(|| format!("database {name:?} not in {}", path.display()))
}

/// Replace (or append) a database line in the file.
///
/// `services` is the raw service list text (e.g. `"files dns myhostname"`
/// or `"files [SUCCESS=return] dns"`); it is validated by round-tripping
/// through the parser before anything is written. Comments, blank lines,
/// and all other database lines are preserved byte-for-byte. The write
/// is atomic (temp file + rename).
pub fn set_db(path: &Path, name: &str, services: &str) -> Result<(), String> {
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    {
        return Err(format!("invalid database name {name:?}"));
    }
    // Validate the service spec by parsing a synthetic line.
    let probe = format!("{name}: {services}");
    let dbs = parse_nsswitch(&probe).map_err(|e| format!("invalid services: {e}"))?;
    let db = dbs
        .into_iter()
        .next()
        .ok_or_else(|| "empty service list".to_string())?;
    let rendered = render_database(&db);

    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = String::with_capacity(text.len() + rendered.len() + 1);
    let mut replaced = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        // Match "name:" at line start (comments/blank skipped naturally).
        if !trimmed.starts_with('#') {
            if let Some((db_name, _)) = trimmed.split_once(':') {
                if db_name.trim() == name {
                    out.push_str(&rendered);
                    out.push('\n');
                    replaced = true;
                    continue;
                }
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    if !replaced {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&rendered);
        out.push('\n');
    }

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("conf.tmp");
    fs::write(&tmp, out).map_err(|e| format!("{}: {e}", tmp.display()))?;
    #[cfg(unix)]
    if let Ok(meta) = fs::metadata(path) {
        let _ = fs::set_permissions(&tmp, meta.permissions());
    }
    fs::rename(&tmp, path).map_err(|e| format!("rename: {e}"))
}

/// Validate the file: parses cleanly and reports databases missing
/// relative to [`KNOWN_DATABASES`] (advisory — real systems legitimately
/// omit some).
pub fn check(path: &Path) -> Result<Vec<String>, String> {
    let dbs = list_dbs(path)?;
    let mut problems = Vec::new();
    let present: std::collections::BTreeSet<&str> = dbs.iter().map(|d| d.name.as_str()).collect();
    for known in KNOWN_DATABASES {
        if !present.contains(known) {
            problems.push(format!("note: database {known:?} not configured"));
        }
    }
    Ok(problems)
}

/// Render all databases to conf text (for `list`).
pub fn render_all(dbs: &[NssDatabase]) -> String {
    let mut out = String::new();
    for db in dbs {
        out.push_str(&render_database(db));
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "# comment\npasswd: files systemd\ngroup: files\n\
                          hosts: files dns myhostname\nshadow: files\n";

    fn tmpfile(name: &str) -> PathBuf {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("snss-{}-{}-{}", std::process::id(), name, seq));
        fs::create_dir_all(&dir).unwrap();
        dir.join("nsswitch.conf")
    }

    #[test]
    fn set_replaces_line_preserving_comments() {
        let p = tmpfile("set");
        fs::write(&p, SAMPLE).unwrap();
        set_db(&p, "hosts", "files [SUCCESS=return] dns").unwrap();
        let text = fs::read_to_string(&p).unwrap();
        assert!(text.contains("# comment"));
        assert!(text.contains("passwd: files systemd"));
        assert!(text.contains("hosts: files [success=return] dns"));
        assert!(!text.contains("myhostname"));
        let _ = fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn set_appends_missing_db() {
        let p = tmpfile("append");
        fs::write(&p, "passwd: files\n").unwrap();
        set_db(&p, "services", "files").unwrap();
        let dbs = list_dbs(&p).unwrap();
        assert!(lookup(&dbs, "services").is_some());
        let _ = fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn set_rejects_invalid_services() {
        let p = tmpfile("bad");
        fs::write(&p, SAMPLE).unwrap();
        assert!(set_db(&p, "hosts", "files [bogus=action]").is_err());
        assert!(set_db(&p, "hosts", "").is_err());
        assert!(set_db(&p, "bad name!", "files").is_err());
        // File untouched.
        assert_eq!(fs::read_to_string(&p).unwrap(), SAMPLE);
        let _ = fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn check_reports_missing() {
        let p = tmpfile("check");
        fs::write(&p, "passwd: files\n").unwrap();
        let problems = check(&p).unwrap();
        assert!(problems.iter().any(|m| m.contains("hosts")));
        assert!(problems.iter().any(|m| m.contains("group")));
        let _ = fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn get_missing_db_errors() {
        let p = tmpfile("get");
        fs::write(&p, SAMPLE).unwrap();
        assert!(get_db(&p, "nonexistent").is_err());
        let db = get_db(&p, "hosts").unwrap();
        assert_eq!(db.services.len(), 3);
        let _ = fs::remove_dir_all(p.parent().unwrap());
    }
}
