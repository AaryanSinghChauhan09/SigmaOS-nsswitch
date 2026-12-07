// SPDX-License-Identifier: GPL-3.0-or-later
//! Parser for `/etc/nsswitch.conf` — the Name Service Switch configuration
//! that glibc uses to order NSS modules per database.
//!
//! Format: `database: service [action] [service [action]...]`
//! where an action is `[status=action]` with status in
//! {success,notfound,unavail,tryagain} and action in {return,continue,merge}.

use std::fmt;

/// NSS status that can trigger an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NssStatus {
    /// Lookup succeeded.
    Success,
    /// Name not found.
    NotFound,
    /// Service unavailable.
    Unavail,
    /// Temporary failure, may succeed later.
    TryAgain,
}

impl NssStatus {
    fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "success" => Some(Self::Success),
            "notfound" => Some(Self::NotFound),
            "unavail" => Some(Self::Unavail),
            "tryagain" => Some(Self::TryAgain),
            _ => None,
        }
    }
}

/// What the switch does when a status occurs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NssAction {
    /// Stop searching this database.
    Return,
    /// Try the next service.
    Continue,
    /// Merge results with the next service (netgroup only).
    Merge,
}

impl NssAction {
    fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "return" => Some(Self::Return),
            "continue" => Some(Self::Continue),
            "merge" => Some(Self::Merge),
            _ => None,
        }
    }
}

/// A `[status=action]` rule attached to the preceding service.
/// When `negated` is set the rule applies to every status *except* `status`
/// (the `!STATUS=action` form used for e.g. `[!UNAVAIL=return]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionRule {
    /// Status that triggers the rule (or is excluded when `negated`).
    pub status: NssStatus,
    /// Whether the rule is negated (`!status=action`).
    pub negated: bool,
    /// Action taken on that status.
    pub action: NssAction,
}

/// One NSS service entry (e.g. `files`, `dns`, `resolve`) plus its actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NssService {
    /// Service name as written in the file.
    pub name: String,
    /// `[status=action]` rules following this service.
    pub actions: Vec<ActionRule>,
}

/// One database line: `name: svc [act] svc [act] ...`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NssDatabase {
    /// Database name (`passwd`, `hosts`, ...).
    pub name: String,
    /// Ordered service list.
    pub services: Vec<NssService>,
}

/// Databases defined by nsswitch.conf(5); used for `query` validation.
pub const KNOWN_DATABASES: &[&str] = &[
    "aliases",
    "ethers",
    "group",
    "gshadow",
    "hosts",
    "initgroups",
    "netgroup",
    "networks",
    "passwd",
    "protocols",
    "rpc",
    "services",
    "shadow",
];

/// Parse error with 1-based line number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NssConfError {
    /// 1-based line number.
    pub line: usize,
    /// What was wrong.
    pub message: String,
}

impl fmt::Display for NssConfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "nsswitch.conf:{}: {}", self.line, self.message)
    }
}

impl std::error::Error for NssConfError {}

/// Parse nsswitch.conf text into databases in file order.
///
/// Lines starting with `#` and blank lines are ignored. A database with
/// no services is an error (real nsswitch treats it as "files" implicitly
/// for some dbs, but an empty list is almost always a typo).
pub fn parse_nsswitch(text: &str) -> Result<Vec<NssDatabase>, NssConfError> {
    let mut dbs = Vec::new();
    for (idx, raw) in text.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (name, rest) = line.split_once(':').ok_or_else(|| NssConfError {
            line: line_no,
            message: format!("expected 'database: services', got {line:?}"),
        })?;
        let name = name.trim().to_string();
        if name.is_empty() {
            return Err(NssConfError {
                line: line_no,
                message: "empty database name".into(),
            });
        }
        let mut services: Vec<NssService> = Vec::new();
        for tok in rest.split_whitespace() {
            if let Some(inner) = tok.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
                let (status, action) = inner.split_once('=').ok_or_else(|| NssConfError {
                    line: line_no,
                    message: format!("bad action {tok:?}, want [status=action]"),
                })?;
                let (negated, status) = match status.strip_prefix('!') {
                    Some(rest) => (true, rest),
                    None => (false, status),
                };
                let status = NssStatus::parse(status).ok_or_else(|| NssConfError {
                    line: line_no,
                    message: format!("unknown status {status:?}"),
                })?;
                let action = NssAction::parse(action).ok_or_else(|| NssConfError {
                    line: line_no,
                    message: format!("unknown action {action:?}"),
                })?;
                match services.last_mut() {
                    Some(svc) => svc.actions.push(ActionRule {
                        status,
                        negated,
                        action,
                    }),
                    None => {
                        return Err(NssConfError {
                            line: line_no,
                            message: format!("action {tok:?} before any service"),
                        })
                    }
                }
            } else {
                services.push(NssService {
                    name: tok.to_string(),
                    actions: Vec::new(),
                });
            }
        }
        if services.is_empty() {
            return Err(NssConfError {
                line: line_no,
                message: format!("database {name:?} has no services"),
            });
        }
        dbs.push(NssDatabase { name, services });
    }
    Ok(dbs)
}

/// Find a database by name (case-sensitive, as glibc treats it).
pub fn lookup<'a>(dbs: &'a [NssDatabase], name: &str) -> Option<&'a NssDatabase> {
    dbs.iter().find(|d| d.name == name)
}

/// Render one database back to nsswitch.conf line form.
pub fn render_database(db: &NssDatabase) -> String {
    let mut out = format!("{}:", db.name);
    for svc in &db.services {
        out.push(' ');
        out.push_str(&svc.name);
        for rule in &svc.actions {
            let bang = if rule.negated { "!" } else { "" };
            out.push_str(&format!(
                " [{}{}={}]",
                bang,
                status_name(rule.status),
                action_name(rule.action)
            ));
        }
    }
    out
}

fn status_name(s: NssStatus) -> &'static str {
    match s {
        NssStatus::Success => "success",
        NssStatus::NotFound => "notfound",
        NssStatus::Unavail => "unavail",
        NssStatus::TryAgain => "tryagain",
    }
}

fn action_name(a: NssAction) -> &'static str {
    match a {
        NssAction::Return => "return",
        NssAction::Continue => "continue",
        NssAction::Merge => "merge",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_realistic_file() {
        let text = r#"
# comment
passwd:         files systemd
group:          files systemd
gshadow:        files systemd
shadow:         files systemd
hosts:          files mdns4_minimal [NOTFOUND=return] resolve [!UNAVAIL=return] dns myhostname
networks:       files
protocols:      db files
services:       db files
ethers:         db files
netgroup:       nis
"#;
        let dbs = parse_nsswitch(text).unwrap();
        assert_eq!(dbs.len(), 10);
        let hosts = lookup(&dbs, "hosts").unwrap();
        assert_eq!(hosts.services.len(), 5);
        assert_eq!(hosts.services[1].name, "mdns4_minimal");
        assert_eq!(
            hosts.services[1].actions,
            vec![ActionRule {
                status: NssStatus::NotFound,
                negated: false,
                action: NssAction::Return
            }]
        );
        assert_eq!(
            hosts.services[2].actions,
            vec![ActionRule {
                status: NssStatus::Unavail,
                negated: true,
                action: NssAction::Return
            }]
        );
    }

    #[test]
    fn skips_comments_and_blanks() {
        let dbs = parse_nsswitch("# c\n\npasswd: files\n").unwrap();
        assert_eq!(dbs.len(), 1);
    }

    #[test]
    fn rejects_missing_colon() {
        let err = parse_nsswitch("passwd files\n").unwrap_err();
        assert_eq!(err.line, 1);
    }

    #[test]
    fn rejects_action_before_service() {
        assert!(parse_nsswitch("hosts: [NOTFOUND=return] dns\n").is_err());
    }

    #[test]
    fn rejects_bad_status() {
        assert!(parse_nsswitch("hosts: files [bogus=return]\n").is_err());
    }

    #[test]
    fn rejects_empty_service_list() {
        assert!(parse_nsswitch("hosts:\n").is_err());
    }

    #[test]
    fn roundtrip_render() {
        let text = "hosts: files dns [notfound=return] myhostname\n";
        let dbs = parse_nsswitch(text).unwrap();
        assert_eq!(render_database(&dbs[0]), text.trim_end());
    }

    #[test]
    fn merge_action_parses() {
        let dbs = parse_nsswitch("netgroup: nis [SUCCESS=merge] files\n").unwrap();
        assert!(!dbs[0].services[0].actions[0].negated);
        assert_eq!(dbs[0].services[0].actions[0].action, NssAction::Merge);
    }
}
