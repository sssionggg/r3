#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::protocol::redact_sensitive_text;

pub const DEFAULT_REMOTE_T3_PORT: u16 = 3773;
const SSH_READY_TIMEOUT: Duration = Duration::from_secs(20);
const SSH_PROBE_INTERVAL: Duration = Duration::from_millis(120);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredSshHost {
    pub alias: String,
    pub host_name: Option<String>,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub identity_file: Option<String>,
    pub source: &'static str,
}

impl DiscoveredSshHost {
    pub fn display_target(&self) -> String {
        let host = self.host_name.as_deref().unwrap_or(&self.alias);
        let with_user = match self.user.as_deref() {
            Some(u) if !u.is_empty() => format!("{u}@{host}"),
            _ => host.to_owned(),
        };
        match self.port {
            Some(p) if p != 22 => format!("{with_user}:{p}"),
            _ => with_user,
        }
    }
}

fn parse_nonzero_port(raw: &str, label: &str) -> Result<u16, String> {
    let port = raw
        .parse::<u16>()
        .map_err(|_| format!("Invalid {label} '{raw}'."))?;
    if port == 0 {
        let mut chars = label.chars();
        let cap = match chars.next() {
            Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
            None => String::new(),
        };
        return Err(format!("{cap} must be between 1 and 65535."));
    }
    Ok(port)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshTunnelTarget {
    pub host: String,
    pub user: Option<String>,
    pub ssh_port: Option<u16>,
    pub remote_port: u16,
}

impl SshTunnelTarget {
    pub fn parse(
        raw_host: &str,
        raw_ssh_port: &str,
        raw_remote_port: &str,
    ) -> Result<Self, String> {
        let trimmed = raw_host.trim();
        if trimmed.is_empty() {
            return Err("Enter an SSH host alias or user@hostname.".to_owned());
        }
        if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err("SSH host cannot contain whitespace or control characters.".to_owned());
        }
        let (user, host_and_port) = match trimmed.split_once('@') {
            Some((u, rest)) => {
                let u = u.trim();
                if u.is_empty() || u.starts_with('-') {
                    return Err("SSH username is invalid.".to_owned());
                }
                (Some(u.to_owned()), rest.trim())
            }
            None => (None, trimmed),
        };
        if host_and_port.is_empty() || host_and_port.starts_with('-') {
            return Err("SSH hostname cannot be empty or start with '-'.".to_owned());
        }
        // Support `host:2222` or `[::1]:2222` when ssh_port field is blank.
        let (host, inline_port) = if let Some(rest) = host_and_port.strip_prefix('[') {
            if let Some((bracketed, after)) = rest.split_once(']') {
                let port = if let Some(p_str) = after.strip_prefix(':') {
                    Some(parse_nonzero_port(p_str, "SSH port")?)
                } else if after.is_empty() {
                    None
                } else {
                    return Err("Invalid bracketed IPv6 SSH host.".to_owned());
                };
                (bracketed.to_owned(), port)
            } else {
                return Err("Unclosed '[' in SSH host.".to_owned());
            }
        } else if host_and_port.matches(':').count() == 1 {
            let (h, p_str) = host_and_port.split_once(':').unwrap();
            (h.to_owned(), Some(parse_nonzero_port(p_str, "SSH port")?))
        } else {
            (host_and_port.to_owned(), None)
        };
        if host.is_empty() || host.starts_with('-') {
            return Err("SSH hostname cannot be empty or start with '-'.".to_owned());
        }

        let ssh_port_trimmed = raw_ssh_port.trim();
        let explicit_ssh_port = if ssh_port_trimmed.is_empty() {
            None
        } else {
            Some(parse_nonzero_port(ssh_port_trimmed, "SSH port")?)
        };

        let remote_port_trimmed = raw_remote_port.trim();
        let remote_port = if remote_port_trimmed.is_empty() {
            DEFAULT_REMOTE_T3_PORT
        } else {
            parse_nonzero_port(remote_port_trimmed, "remote port")?
        };

        Ok(Self {
            host,
            user,
            ssh_port: explicit_ssh_port.or(inline_port),
            remote_port,
        })
    }

    pub fn destination(&self) -> String {
        match self.user.as_deref() {
            Some(u) if !u.is_empty() => format!("{u}@{}", self.host),
            _ => self.host.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshPortForwardInfo {
    pub local_port: u16,
    pub remote_port: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveSshTunnelInfo {
    pub destination: String,
    pub ssh_port: Option<u16>,
    pub local_port: u16,
    pub remote_port: u16,
    pub forwards: Vec<SshPortForwardInfo>,
}

// ---------------------------------------------------------------------------
// OpenSSH config & known_hosts discovery (mirrors `packages/ssh/src/config.ts`)
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
struct ParsedSshLine {
    directive: String,
    args: Option<Vec<String>>,
}

/// Mirrors OpenSSH `readconf` + `argv_split()`: optional `=` after keyword, single/double quotes,
/// escapes `\\`, `\"`, `\'`, and unquoted `\ `, and `#` starting a comment only at token start.
fn parse_ssh_config_line(line: &str) -> Option<ParsedSshLine> {
    let trimmed_end = line.trim_end_matches([' ', '\t', '\r', '\x0c']);
    let trimmed_start = trimmed_end.trim_start_matches([' ', '\t', '\r']);
    if trimmed_start.is_empty() || trimmed_start.starts_with('#') {
        return None;
    }

    let kw_end = trimmed_start
        .find([' ', '\t', '\r', '='])
        .unwrap_or(trimmed_start.len());
    let directive = trimmed_start[..kw_end].to_ascii_lowercase();
    let mut rest = trimmed_start[kw_end..].trim_start_matches([' ', '\t', '\r']);
    if let Some(after_eq) = rest.strip_prefix('=') {
        rest = after_eq.trim_start_matches([' ', '\t', '\r']);
    }

    let mut args = Vec::new();
    let mut token: Option<String> = None;
    let mut quote: Option<char> = None;
    let chars: Vec<char> = rest.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        let next = chars.get(i + 1).copied();
        if ch == '\\'
            && let Some(n) = next
            && (matches!(n, '"' | '\'' | '\\') || (quote.is_none() && n == ' '))
        {
            token.get_or_insert_with(String::new).push(n);
            i += 2;
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                token.get_or_insert_with(String::new).push(ch);
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
            token.get_or_insert_with(String::new);
        } else if ch == ' ' || ch == '\t' {
            if let Some(tok) = token.take() {
                args.push(tok);
            }
        } else if ch == '#' && token.is_none() {
            break;
        } else {
            token.get_or_insert_with(String::new).push(ch);
        }
        i += 1;
    }

    if quote.is_some() {
        return Some(ParsedSshLine {
            directive,
            args: None,
        });
    }
    if let Some(tok) = token {
        args.push(tok);
    }
    Some(ParsedSshLine {
        directive,
        args: Some(args),
    })
}

fn has_ssh_pattern(value: &str) -> bool {
    value.contains('*') || value.contains('?') || value.starts_with('!')
}

fn has_glob_wildcard(value: &str) -> bool {
    value.contains('*') || value.contains('?')
}

/// OpenSSH matches Include globs and Host patterns byte-wise (`?` matches one UTF-8 byte).
fn glob_match_bytes(pattern: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0usize, 0usize);
    let mut star_idx: Option<usize> = None;
    let mut match_idx = 0usize;

    while t < text.len() {
        if p < pattern.len() && (pattern[p] == b'?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == b'*' {
            star_idx = Some(p);
            match_idx = t;
            p += 1;
        } else if let Some(s) = star_idx {
            p = s + 1;
            match_idx += 1;
            t = match_idx;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == b'*' {
        p += 1;
    }
    p == pattern.len()
}

fn matches_host_patterns(alias: &str, patterns: &[String]) -> bool {
    let mut matched = false;
    for pattern in patterns {
        let (negated, host_pattern) = match pattern.strip_prefix('!') {
            Some(rest) => (true, rest),
            None => (false, pattern.as_str()),
        };
        let is_match = host_pattern == "*"
            || if has_ssh_pattern(host_pattern) {
                glob_match_bytes(host_pattern.as_bytes(), alias.as_bytes())
            } else {
                host_pattern == alias
            };
        if !is_match {
            continue;
        }
        if negated {
            return false;
        }
        matched = true;
    }
    matched
}

fn expand_home_path(input: &str, home_dir: &Path) -> PathBuf {
    if input == "~" {
        return home_dir.to_path_buf();
    }
    if let Some(rest) = input.strip_prefix("~/").or_else(|| input.strip_prefix("~\\")) {
        return home_dir.join(rest);
    }
    PathBuf::from(input)
}

fn expand_glob_path(pattern: &Path) -> Vec<PathBuf> {
    let raw = pattern.to_string_lossy();
    if !has_glob_wildcard(&raw) {
        return vec![pattern.to_path_buf()];
    }
    let Some(parent) = pattern.parent() else {
        return Vec::new();
    };
    let Some(base_os) = pattern.file_name() else {
        return Vec::new();
    };
    let base = base_os.to_string_lossy();
    let dirs = expand_glob_path(parent);
    let mut matched = Vec::new();
    for dir in dirs {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name_os = entry.file_name();
            let name = name_os.to_string_lossy();
            if name.starts_with('.') && !base.starts_with('.') {
                continue;
            }
            if glob_match_bytes(base.as_bytes(), name.as_bytes()) {
                matched.push(entry.path());
            }
        }
    }
    matched.sort_by(|a, b| a.as_os_str().as_encoded_bytes().cmp(b.as_os_str().as_encoded_bytes()));
    matched
}

#[derive(Clone, Debug)]
struct HostRule {
    conditions: Vec<Option<Vec<String>>>,
    directive: Option<&'static str>,
    value: Option<String>,
}

fn resolve_rule_value(alias: &str, directive: &'static str, rules: &[HostRule]) -> Option<String> {
    for rule in rules {
        if rule.directive.is_some() && rule.directive != Some(directive) {
            continue;
        }
        let excluded = rule.conditions.iter().any(|cond| match cond {
            Some(pats) => !matches_host_patterns(alias, pats),
            None => false,
        });
        if excluded {
            continue;
        }
        if rule.conditions.iter().any(Option::is_none) {
            return None;
        }
        return rule.value.clone();
    }
    None
}

fn collect_ssh_config_file(
    file_path: &Path,
    visited: &mut HashSet<PathBuf>,
    home_dir: &Path,
    aliases_order: &mut Vec<String>,
    aliases_seen: &mut HashSet<String>,
    rules: &mut Vec<HostRule>,
    inherited_conditions: &[Option<Vec<String>>],
) {
    let resolved = fs::canonicalize(file_path).unwrap_or_else(|_| file_path.to_path_buf());
    if visited.contains(&resolved) {
        rules.push(HostRule {
            conditions: inherited_conditions.to_vec(),
            directive: None,
            value: None,
        });
        return;
    }
    let Ok(meta) = fs::metadata(&resolved) else {
        return;
    };
    if meta.is_dir() {
        return;
    }
    let Ok(raw) = fs::read_to_string(&resolved) else {
        return;
    };
    visited.insert(resolved);

    let mut current_condition: Option<Vec<String>> = Some(vec!["*".to_owned()]);
    for line in raw.lines() {
        let Some(parsed) = parse_ssh_config_line(line) else {
            continue;
        };
        let mut conditions = inherited_conditions.to_vec();
        conditions.push(current_condition.clone());

        match parsed.directive.as_str() {
            "host" => {
                current_condition = parsed.args.clone();
                if let Some(args) = parsed.args {
                    for alias in args {
                        if !alias.is_empty()
                            && !has_ssh_pattern(&alias)
                            && aliases_seen.insert(alias.clone())
                        {
                            aliases_order.push(alias);
                        }
                    }
                }
            }
            "match" => {
                current_condition = None;
            }
            "hostname" | "user" | "identityfile" => {
                let directive = match parsed.directive.as_str() {
                    "hostname" => "hostname",
                    "user" => "user",
                    _ => "identityfile",
                };
                let value = parsed
                    .args
                    .as_ref()
                    .filter(|a| a.len() == 1)
                    .map(|a| a[0].clone());
                rules.push(HostRule {
                    conditions,
                    directive: Some(directive),
                    value,
                });
            }
            "port" => {
                let val = parsed
                    .args
                    .as_ref()
                    .filter(|a| a.len() == 1)
                    .and_then(|a| a[0].parse::<u16>().ok())
                    .filter(|&p| p >= 1)
                    .map(|p| p.to_string());
                rules.push(HostRule {
                    conditions,
                    directive: Some("port"),
                    value: val,
                });
            }
            "include" => {
                let Some(args) = parsed.args else {
                    rules.push(HostRule {
                        conditions,
                        directive: None,
                        value: None,
                    });
                    continue;
                };
                for include_pat in args {
                    if include_pat.contains('%')
                        || include_pat.contains("${")
                        || include_pat.contains('[')
                    {
                        rules.push(HostRule {
                            conditions: conditions.clone(),
                            directive: None,
                            value: None,
                        });
                        continue;
                    }
                    let expanded = expand_home_path(&include_pat, home_dir);
                    let full_pat = if expanded.is_absolute() {
                        expanded
                    } else {
                        home_dir.join(".ssh").join(expanded)
                    };
                    for inc_path in expand_glob_path(&full_pat) {
                        collect_ssh_config_file(
                            &inc_path,
                            visited,
                            home_dir,
                            aliases_order,
                            aliases_seen,
                            rules,
                            &conditions,
                        );
                    }
                }
            }
            _ => {}
        }
    }
}

fn parse_known_hosts_token(raw_host: &str) -> Option<(String, Option<u16>)> {
    if raw_host.is_empty()
        || raw_host.starts_with('|')
        || raw_host.starts_with('!')
        || raw_host.contains('*')
        || raw_host.contains('?')
    {
        return None;
    }
    if let Some(rest) = raw_host.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        let port = after.strip_prefix(':')?.parse::<u16>().ok()?;
        if host.is_empty() || port == 0 {
            return None;
        }
        return Some((host.to_owned(), Some(port)));
    }
    Some((raw_host.to_owned(), None))
}

fn collect_known_hosts(
    known_hosts_path: &Path,
    covered_host_ports: &HashSet<(String, Option<u16>)>,
    covered_aliases: &HashSet<String>,
) -> Vec<DiscoveredSshHost> {
    let Ok(raw) = fs::read_to_string(known_hosts_path) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(first) = parts.next() else {
            continue;
        };
        let host_field = if first.starts_with('@') {
            if first == "@revoked" {
                continue;
            }
            match parts.next() {
                Some(next) => next,
                None => continue,
            }
        } else {
            first
        };
        for raw_host in host_field.split(',') {
            let Some((hostname, port)) = parse_known_hosts_token(raw_host) else {
                continue;
            };
            let key_port = port.filter(|&p| p != 22);
            if covered_aliases.contains(&hostname)
                || covered_host_ports.contains(&(hostname.clone(), key_port))
                || covered_host_ports.contains(&(hostname.clone(), None))
            {
                continue;
            }
            if !seen.insert((hostname.clone(), key_port)) {
                continue;
            }
            out.push(DiscoveredSshHost {
                alias: hostname.clone(),
                host_name: Some(hostname),
                user: None,
                port: key_port,
                identity_file: None,
                source: "known_hosts",
            });
        }
    }
    out
}

/// Discovers SSH host aliases from `~/.ssh/config` (recursively resolving `Include` globs)
/// plus unhashed entries in `~/.ssh/known_hosts` not already covered by an alias.
pub fn discover_ssh_hosts(home_dir_override: Option<&Path>) -> Vec<DiscoveredSshHost> {
    let owned_home;
    let home_dir = match home_dir_override {
        Some(h) => h,
        None => {
            let Some(h) = std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(PathBuf::from)
            else {
                return Vec::new();
            };
            owned_home = h;
            &owned_home
        }
    };

    let ssh_dir = home_dir.join(".ssh");
    let config_path = ssh_dir.join("config");
    let mut visited = HashSet::new();
    let mut aliases_order = Vec::new();
    let mut aliases_seen = HashSet::new();
    let mut rules = Vec::new();

    if config_path.exists() {
        collect_ssh_config_file(
            &config_path,
            &mut visited,
            home_dir,
            &mut aliases_order,
            &mut aliases_seen,
            &mut rules,
            &[],
        );
    }

    let mut out = Vec::with_capacity(aliases_order.len());
    let mut covered_host_ports: HashSet<(String, Option<u16>)> = HashSet::new();

    for alias in aliases_order {
        let host_name = resolve_rule_value(&alias, "hostname", &rules).and_then(|hn| {
            if hn.contains('$') {
                return None;
            }
            // Reject unsupported %-tokens other than %h.
            let mut chars = hn.chars().peekable();
            while let Some(c) = chars.next() {
                if c == '%' && chars.peek() != Some(&'h') {
                    return None;
                }
            }
            Some(hn.replace("%h", &alias))
        });
        let user = resolve_rule_value(&alias, "user", &rules);
        let port = resolve_rule_value(&alias, "port", &rules)
            .and_then(|p| p.parse::<u16>().ok());
        let identity_file = resolve_rule_value(&alias, "identityfile", &rules);

        let key_port = port.filter(|&p| p != 22);
        covered_host_ports.insert((alias.clone(), key_port));
        if let Some(ref hn) = host_name {
            covered_host_ports.insert((hn.clone(), key_port));
        }

        out.push(DiscoveredSshHost {
            alias,
            host_name,
            user,
            port,
            identity_file,
            source: "config",
        });
    }

    let known_hosts_path = ssh_dir.join("known_hosts");
    if known_hosts_path.exists() {
        out.extend(collect_known_hosts(
            &known_hosts_path,
            &covered_host_ports,
            &aliases_seen,
        ));
    }

    out
}

// ---------------------------------------------------------------------------
// SSH Auth failure classifiers (mirrors `packages/ssh/src/auth.ts`)
// ---------------------------------------------------------------------------

pub fn is_ssh_agent_signing_failure(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("sign_and_send_pubkey: signing failed")
        && (lower.contains("from agent:")
            || lower.contains("agent refused operation")
            || lower.contains("communication with agent failed"))
}

pub fn is_ssh_auth_failure(stderr: &str) -> bool {
    if is_ssh_agent_signing_failure(stderr) {
        return false;
    }
    let lower = stderr.to_ascii_lowercase();
    (lower.contains("permission denied (")
        && (lower.contains("publickey")
            || lower.contains("password")
            || lower.contains("keyboard-interactive")
            || lower.contains("hostbased")
            || lower.contains("gssapi-with-mic")))
        || lower.contains("authentication failed")
        || lower.contains("too many authentication failures")
}

// ---------------------------------------------------------------------------
// SSH Tunnel & Multiplexed Port-Forward Manager
// ---------------------------------------------------------------------------

pub fn allocate_loopback_port() -> Result<u16, String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("Failed to allocate local loopback port: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("Failed to read allocated port: {e}"))?
        .port();
    drop(listener);
    Ok(port)
}

fn push_ssh_opt(args: &mut Vec<String>, opt: impl Into<String>) {
    args.push("-o".to_owned());
    args.push(opt.into());
}

fn loopback_forward(local_port: u16, remote_port: u16) -> String {
    format!("127.0.0.1:{local_port}:127.0.0.1:{remote_port}")
}

pub fn build_ssh_tunnel_args(
    target: &SshTunnelTarget,
    local_port: u16,
    remote_port: u16,
    batch_mode: bool,
    control_path: Option<&Path>,
    is_master: bool,
) -> Vec<String> {
    let mut args = vec!["-N".to_owned()];
    for opt in [
        "ExitOnForwardFailure=yes",
        if batch_mode {
            "BatchMode=yes"
        } else {
            "BatchMode=no"
        },
        "ConnectTimeout=10",
        "ServerAliveInterval=15",
        "ServerAliveCountMax=3",
        "RemoteCommand=none",
        "RequestTTY=no",
        "NumberOfPasswordPrompts=1",
        "ClearAllForwardings=yes",
        "ForwardAgent=no",
        "ForwardX11=no",
        "PermitLocalCommand=no",
        "Tunnel=no",
    ] {
        push_ssh_opt(&mut args, opt);
    }
    args.push("-L".to_owned());
    args.push(loopback_forward(local_port, remote_port));
    if let Some(cp) = control_path {
        push_ssh_opt(
            &mut args,
            if is_master {
                "ControlMaster=auto"
            } else {
                "ControlMaster=no"
            },
        );
        push_ssh_opt(&mut args, format!("ControlPath={}", cp.to_string_lossy()));
        if is_master {
            push_ssh_opt(&mut args, "ControlPersist=no");
        }
    }
    if let Some(p) = target.ssh_port {
        args.push("-p".to_owned());
        args.push(p.to_string());
    }
    args.push("--".to_owned());
    args.push(target.destination());
    args
}

#[cfg(unix)]
fn set_private_mode(path: &Path, mode: u32) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .map_err(|e| format!("Failed to set permissions on {}: {e}", path.display()))
}

#[cfg(not(unix))]
fn set_private_mode(_path: &Path, _mode: u32) -> Result<(), String> {
    Ok(())
}

/// One-shot `0600` secret file passed to the askpass helper so the SSH password/passphrase never
/// enters the long-lived `ssh -N` process environment and cannot be replayed to subsequent prompts.
struct TempAskpassSecret {
    path: PathBuf,
}

impl TempAskpassSecret {
    fn create(runtime_dir: &Path, secret: &str) -> Result<Self, String> {
        use std::io::Write as _;
        let path = runtime_dir.join(format!("askpass-{}.secret", uuid::Uuid::new_v4()));
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts
            .open(&path)
            .map_err(|e| format!("Failed to create SSH askpass secret file: {e}"))?;
        if let Err(e) = file.write_all(secret.as_bytes()).and_then(|()| file.sync_all()) {
            let _ = fs::remove_file(&path);
            return Err(format!("Failed to write SSH askpass secret file: {e}"));
        }
        drop(file);
        if let Err(e) = set_private_mode(&path, 0o600) {
            let _ = fs::remove_file(&path);
            return Err(e);
        }
        Ok(Self { path })
    }
}

impl Drop for TempAskpassSecret {
    fn drop(&mut self) {
        if let Ok(meta) = fs::metadata(&self.path) {
            let zeros = vec![0u8; (meta.len() as usize).min(4096)];
            let _ = fs::write(&self.path, &zeros);
        }
        let _ = fs::remove_file(&self.path);
    }
}

fn ensure_askpass_helper(runtime_dir: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(runtime_dir)
        .map_err(|e| format!("Failed to create SSH runtime directory: {e}"))?;
    set_private_mode(runtime_dir, 0o700)?;

    let helper_path = runtime_dir.join("ssh-askpass.sh");
    // ProxyJump children inherit askpass. Reject confirmations and unfamiliar prompts
    // before even opening the file, so a later prompt from the intended host can use it.
    let script = r#"#!/bin/sh
export LC_ALL=C
[ -z "${SSH_ASKPASS_PROMPT:-}" ] || exit 1
[ -n "${R3_SSH_EXPECTED_HOST:-}" ] && [ -n "${R3_SSH_EXPECTED_DEST:-}" ] || exit 1
# When ProxyJump/ProxyCommand is configured, OpenSSH inherits SSH_ASKPASS into jump children
# (which run with -W and without r3's control socket). Verify the invoking ssh process owns our
# exact control socket so a jump hop sharing user@host on another port cannot capture the secret.
if [ -n "${R3_SSH_CONTROL_SOCKET:-}" ]; then
  caller_args=$(ps -o args= -p "$PPID" 2>/dev/null) || exit 1
  case "$caller_args" in
    *" -W "*|*" -W"*) exit 1 ;;
  esac
  case "$caller_args" in
    *"$R3_SSH_CONTROL_SOCKET"*) ;;
    *) exit 1 ;;
  esac
fi
case "${1:-}" in *[[:cntrl:]]*) exit 1 ;; esac
lower() { printf '%s' "$1" | tr '[:upper:]' '[:lower:]'; }
prompt=$(lower "${1:-}")
prompt=${prompt% }
nl='
'
# A jump host can word its own prompt like that for a key. Only the keys this server is signed in
# to with may be asked about, by the exact path OpenSSH has for them.
check_key() {
  [ -n "$1" ] && [ -n "${R3_SSH_EXPECTED_KEY_PATH:-}" ] || exit 1
  case "$nl$R3_SSH_EXPECTED_KEY_PATH$nl" in
    *"$nl$1$nl"*) return 0 ;;
  esac
  exit 1
}
check_destination() {
  host=$(lower "$R3_SSH_EXPECTED_HOST")
  dest=$(lower "$R3_SSH_EXPECTED_DEST")
  case "$1" in
    "$host"|"$dest") return 0 ;;
    ?*@"$host") [ "$dest" = "$host" ] && [ "${1#*@}" = "$host" ] && return 0 ;;
  esac
  exit 1
}
case "$prompt" in
  password:|passphrase:|"enter password:"|"enter passphrase:")
    [ "${R3_SSH_ALLOW_BARE_PROMPT:-0}" = "1" ] || exit 1 ;;
  "enter passphrase for key '"*"':")
    key=${1% }
    key=${key#*\'}
    check_key "${key%\':}" ;;
  *"'s password:"|*"'s passphrase:") check_destination "${prompt%"'s "*}" ;;
  "("*") password:"|"("*") passphrase:")
    target=${prompt#(}
    check_destination "${target%") "*}" ;;
  "("*") password for "*:|"("*") passphrase for "*:)
    target=${prompt#(}
    check_destination "${target%") "*}"
    rest=${prompt#*" for "}
    check_destination "${rest%:}" ;;
  *) exit 1 ;;
esac
file=${R3_SSH_AUTH_SECRET_FILE:-}
[ -f "$file" ] || exit 1
secret=$(cat -- "$file") || exit 1
rm -- "$file" || exit 1
printf '%s\n' "$secret"
"#;
    let needs_write = fs::read_to_string(&helper_path).ok().as_deref() != Some(script);
    if needs_write {
        fs::write(&helper_path, script)
            .map_err(|e| format!("Failed to write SSH askpass helper: {e}"))?;
    }
    set_private_mode(&helper_path, 0o700)?;
    Ok(helper_path)
}

fn short_control_socket_path(
    runtime_dir: &Path,
    target: &SshTunnelTarget,
) -> Result<(PathBuf, Option<PathBuf>), String> {
    let hash = crate::protocol::canonical_json_digest(&serde_json::json!({
        "dest": target.destination(),
        "port": target.ssh_port,
        "remote": target.remote_port,
    }));
    let short = &hash[..hash.len().min(12)];
    let candidate = runtime_dir.join(format!("cm-{short}"));
    // macOS UNIX_PATH_MAX is 104 bytes, and OpenSSH appends a ~17-byte temp suffix when binding
    // the control socket; fall back to a randomized private dir in /tmp if too long.
    if candidate.as_os_str().len() < 84 {
        Ok((candidate, None))
    } else {
        let nonce = &uuid::Uuid::new_v4().simple().to_string()[..12];
        let fallback_dir = PathBuf::from(format!("/tmp/r3-ssh-{nonce}"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new()
                .mode(0o700)
                .create(&fallback_dir)
                .map_err(|e| format!("Failed to create SSH control socket dir: {e}"))?;
        }
        #[cfg(not(unix))]
        {
            fs::DirBuilder::new()
                .create(&fallback_dir)
                .map_err(|e| format!("Failed to create SSH control socket dir: {e}"))?;
        }
        set_private_mode(&fallback_dir, 0o700)?;
        Ok((fallback_dir.join(format!("cm-{short}")), Some(fallback_dir)))
    }
}

const SSH_BIN: &str = if cfg!(windows) { "ssh.exe" } else { "ssh" };

fn kill_and_wait(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

const MAX_SSH_STDERR_BYTES: u64 = 64 * 1024;

fn drain_child_stderr(child: &mut Child) -> String {
    let mut buf = Vec::new();
    if let Some(err) = child.stderr.take() {
        let _ = err.take(MAX_SSH_STDERR_BYTES).read_to_end(&mut buf);
    }
    let text = String::from_utf8_lossy(&buf);
    redact_sensitive_text(text.trim())
}

/// Continuously drains `stderr` of a long-lived `ssh` process so kernel pipe buffers never fill up
/// and block the tunnel process.
fn spawn_stderr_drain(child: &mut Child) {
    if let Some(mut err) = child.stderr.take() {
        let _ = std::thread::Builder::new()
            .name("r3-ssh-stderr".to_owned())
            .spawn(move || {
                let _ = std::io::copy(&mut err, &mut std::io::sink());
            });
    }
}

fn stderr_or_else(stderr: String, fallback: impl FnOnce() -> String) -> String {
    if stderr.is_empty() { fallback() } else { stderr }
}

pub enum SshTunnelStartOutcome {
    Ready(ActiveSshTunnelInfo),
    NeedsPassword { destination: String, prompt: String },
    Failed(String),
}

// OpenSSH applies ClearAllForwardings after parsing *all* arguments, including a later
// -L. Install just the requested listener on the authenticated master via its private
// control socket. -F none prevents the control request from loading config forwards,
// and -O never falls back to making a new SSH connection.
fn forward_command(
    target: &SshTunnelTarget,
    control_path: &Path,
    action: &str,
    local_port: u16,
    remote_port: u16,
) -> Command {
    let mut cmd = Command::new(SSH_BIN);
    cmd.args(["-F", "none", "-S"])
        .arg(control_path)
        .args(["-O", action, "-L"])
        .arg(loopback_forward(local_port, remote_port))
        .arg("--")
        .arg(target.destination())
        .env_remove("T3CODE_TOKEN")
        .env_remove("T3CODE_DEV_AUTH_TOKEN")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    cmd
}

const SSH_CONTROL_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
struct SshAskpassExpectation {
    host: String,
    dest: String,
    allow_bare_prompt: bool,
    /// The locked keys OpenSSH may use for this server, as it names them when it asks for their
    /// passphrase. With none, no such question is answered.
    key_paths: Vec<String>,
}

fn wait_child_with_timeout(
    child: &mut Child,
    timeout: Duration,
) -> Result<std::process::ExitStatus, String> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    kill_and_wait(child);
                    return Err("timed out".to_owned());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => {
                kill_and_wait(child);
                return Err(e.to_string());
            }
        }
    }
}

/// Resolves the effective host/user OpenSSH will actually print in askpass prompts (`HostKeyAlias`
/// or `HostName`, plus `User`), and whether `ProxyJump`/`ProxyCommand` is configured.
fn resolve_ssh_askpass_expectation(
    target: &SshTunnelTarget,
    config_file: Option<&Path>,
) -> SshAskpassExpectation {
    let fallback = SshAskpassExpectation {
        host: target.host.clone(),
        dest: target.destination(),
        allow_bare_prompt: false,
        key_paths: Vec::new(),
    };
    let mut cmd = Command::new(SSH_BIN);
    cmd.arg("-G");
    if let Some(cfg) = config_file {
        cmd.arg("-F").arg(cfg);
    }
    if let Some(port) = target.ssh_port {
        cmd.arg("-p").arg(port.to_string());
    }
    cmd.arg("--")
        .arg(target.destination())
        .env_remove("T3CODE_TOKEN")
        .env_remove("T3CODE_DEV_AUTH_TOKEN")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let Ok(mut child) = cmd.spawn() else {
        return fallback;
    };
    let mut stdout = child.stdout.take();
    let Ok(status) = wait_child_with_timeout(&mut child, Duration::from_secs(3)) else {
        return fallback;
    };
    if !status.success() {
        return fallback;
    }
    let mut buf = Vec::new();
    if let Some(ref mut out) = stdout {
        let _ = out.take(MAX_SSH_STDERR_BYTES).read_to_end(&mut buf);
    }
    let text = String::from_utf8_lossy(&buf);
    let mut hostname: Option<String> = None;
    let mut hostkeyalias: Option<String> = None;
    let mut user: Option<String> = None;
    let mut port = String::new();
    let mut identity_files: Vec<&str> = Vec::new();
    let mut has_proxy = false;
    for line in text.lines() {
        let Some((key, val)) = line.split_once(' ') else {
            continue;
        };
        let val = val.trim();
        match key {
            "hostname" if !val.is_empty() => hostname = Some(val.to_owned()),
            "hostkeyalias" if !val.is_empty() && !val.eq_ignore_ascii_case("none") => {
                hostkeyalias = Some(val.to_owned());
            }
            "user" if !val.is_empty() => user = Some(val.to_owned()),
            "port" => port = val.to_owned(),
            "identityfile" => identity_files.push(val),
            "proxyjump" | "proxycommand"
                if !val.is_empty() && !val.eq_ignore_ascii_case("none") =>
            {
                has_proxy = true;
            }
            _ => {}
        }
    }
    let user = user.or_else(|| target.user.clone());
    let host_name = hostname.unwrap_or_else(|| target.host.clone());
    let key_paths = identity_files
        .into_iter()
        .filter_map(|file| {
            expand_identity_path(file, &host_name, &target.host, &port, user.as_deref().unwrap_or(""))
        })
        .filter(|path| fs::read_to_string(path).is_ok_and(|key| is_locked_private_key(&key)))
        .map(|path| shown_key_path(&path).to_owned())
        .collect();
    let host = hostkeyalias.unwrap_or(host_name);
    let dest = match user {
        Some(u) if !u.is_empty() => format!("{u}@{host}"),
        _ => host.clone(),
    };
    SshAskpassExpectation {
        host,
        dest,
        allow_bare_prompt: !has_proxy,
        key_paths,
    }
}

/// The file an `IdentityFile` stands for. `ssh -G` prints it as it is in the config, and OpenSSH
/// asks about the expanded one. `None` when it has something in it that r3 doesn't expand.
fn expand_identity_path(
    raw: &str,
    host_name: &str,
    original_host: &str,
    port: &str,
    remote_user: &str,
) -> Option<String> {
    if raw.contains("${") {
        return None;
    }
    let home = || std::env::var("HOME").ok().filter(|home| !home.is_empty());
    let mut path = String::new();
    let mut rest = raw;
    if let Some(below_home) = raw.strip_prefix("~/") {
        path = format!("{}/", home()?.trim_end_matches('/'));
        rest = below_home;
    } else if raw.starts_with('~') {
        return None;
    }
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            path.push(c);
            continue;
        }
        match chars.next()? {
            '%' => path.push('%'),
            'd' => path.push_str(&home()?),
            'h' => path.push_str(host_name),
            'n' => path.push_str(original_host),
            'p' => path.push_str(port),
            'r' => path.push_str(remote_user),
            'u' => path.push_str(&std::env::var("USER").ok()?),
            _ => return None,
        }
    }
    (!path.is_empty() && !path.chars().any(char::is_control)).then_some(path)
}

/// OpenSSH cuts the path off in its question (`%.100s`).
fn shown_key_path(path: &str) -> &str {
    path.get(..100).unwrap_or(path)
}

/// Whether OpenSSH needs a passphrase to use this private key.
fn is_locked_private_key(key: &str) -> bool {
    // `openssh-key-v1`, and then `none` for its cipher, as far as whole Base64 groups go.
    const UNLOCKED: &str = "b3BlbnNzaC1rZXktdjEAAAAABG5v";
    if let Some((_, body)) = key.split_once(concat!("-----BEGIN ", "OPENSSH PRIVATE KEY-----")) {
        return !body.trim_start().starts_with(UNLOCKED);
    }
    key.contains("PRIVATE KEY-----") && key.contains("ENCRYPTED")
}

fn change_forward(
    target: &SshTunnelTarget,
    control_path: &Path,
    action: &str,
    local_port: u16,
    remote_port: u16,
) -> Result<(), String> {
    let mut child = forward_command(target, control_path, action, local_port, remote_port)
        .spawn()
        .map_err(|e| format!("Failed to launch SSH {action}: {e}"))?;
    let status = wait_child_with_timeout(&mut child, SSH_CONTROL_TIMEOUT)
        .map_err(|e| format!("SSH {action} for remote port {remote_port} failed: {e}"))?;
    if !status.success() {
        let detail = stderr_or_else(drain_child_stderr(&mut child), || {
            format!("ssh exited with {status}")
        });
        return Err(format!("SSH {action} for remote port {remote_port} failed: {detail}"));
    }
    Ok(())
}

pub struct SshTunnelManager {
    runtime_dir: PathBuf,
    fallback_socket_dir: Option<PathBuf>,
    target: Option<SshTunnelTarget>,
    local_port: Option<u16>,
    control_path: Option<PathBuf>,
    primary: Option<Child>,
    forwards: HashMap<u16, u16>, // remote port -> local port on the master
}

impl SshTunnelManager {
    pub fn new() -> Self {
        let runtime_dir =
            std::env::temp_dir().join(format!("r3-ssh-{}", uuid::Uuid::new_v4()));
        Self {
            runtime_dir,
            fallback_socket_dir: None,
            target: None,
            local_port: None,
            control_path: None,
            primary: None,
            forwards: HashMap::new(),
        }
    }

    pub fn active_info(&self) -> Option<ActiveSshTunnelInfo> {
        let target = self.target.as_ref()?;
        let local_port = self.local_port?;
        let mut forwards: Vec<SshPortForwardInfo> = self
            .forwards
            .iter()
            .map(|(&remote_port, &local_port)| SshPortForwardInfo {
                local_port,
                remote_port,
            })
            .collect();
        forwards.sort_by_key(|f| f.remote_port);
        Some(ActiveSshTunnelInfo {
            destination: target.destination(),
            ssh_port: target.ssh_port,
            local_port,
            remote_port: target.remote_port,
            forwards,
        })
    }

    pub fn is_primary_alive(&mut self) -> bool {
        let Some(primary) = self.primary.as_mut() else {
            return false;
        };
        matches!(primary.try_wait(), Ok(None))
    }

    pub fn close_all(&mut self) {
        self.forwards.clear();
        if let Some(mut primary) = self.primary.take() {
            kill_and_wait(&mut primary);
        }
        if let Some(cp) = self.control_path.take() {
            let _ = fs::remove_file(cp);
        }
        if let Some(dir) = self.fallback_socket_dir.take() {
            let _ = fs::remove_dir_all(dir);
        }
        self.target = None;
        self.local_port = None;
    }

    pub fn start_tunnel(
        &mut self,
        target: SshTunnelTarget,
        auth_secret: Option<&str>,
    ) -> SshTunnelStartOutcome {
        self.close_all();

        let local_port = match allocate_loopback_port() {
            Ok(p) => p,
            Err(e) => return SshTunnelStartOutcome::Failed(e),
        };
        if let Err(e) = fs::create_dir_all(&self.runtime_dir) {
            return SshTunnelStartOutcome::Failed(format!(
                "Failed to create SSH runtime directory: {e}"
            ));
        }
        if let Err(e) = set_private_mode(&self.runtime_dir, 0o700) {
            return SshTunnelStartOutcome::Failed(e);
        }
        let (control_path, fallback_dir) =
            match short_control_socket_path(&self.runtime_dir, &target) {
                Ok(pair) => pair,
                Err(e) => return SshTunnelStartOutcome::Failed(e),
            };
        self.fallback_socket_dir = fallback_dir;
        let _ = fs::remove_file(&control_path);

        let batch_mode = auth_secret.is_none();
        let args = build_ssh_tunnel_args(
            &target,
            local_port,
            target.remote_port,
            batch_mode,
            Some(&control_path),
            true,
        );

        let mut cmd = Command::new(SSH_BIN);
        cmd.args(&args)
            .env_remove("T3CODE_TOKEN")
            .env_remove("T3CODE_DEV_AUTH_TOKEN")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        let _temp_secret_guard = if let Some(secret) = auth_secret {
            let helper = match ensure_askpass_helper(&self.runtime_dir) {
                Ok(h) => h,
                Err(e) => return SshTunnelStartOutcome::Failed(e),
            };
            let secret_file = match TempAskpassSecret::create(&self.runtime_dir, secret) {
                Ok(f) => f,
                Err(e) => return SshTunnelStartOutcome::Failed(e),
            };
            let expected = resolve_ssh_askpass_expectation(&target, None);
            cmd.env("SSH_ASKPASS", &helper)
                .env("SSH_ASKPASS_REQUIRE", "force")
                .env("R3_SSH_EXPECTED_HOST", &expected.host)
                .env("R3_SSH_EXPECTED_DEST", &expected.dest)
                .env(
                    "R3_SSH_ALLOW_BARE_PROMPT",
                    if expected.allow_bare_prompt { "1" } else { "0" },
                )
                .env("R3_SSH_EXPECTED_KEY_PATH", expected.key_paths.join("\n"))
                .env("R3_SSH_AUTH_SECRET_FILE", &secret_file.path);
            if !expected.allow_bare_prompt {
                cmd.env("R3_SSH_CONTROL_SOCKET", &control_path);
            }
            if std::env::var_os("DISPLAY").is_none() {
                cmd.env("DISPLAY", "r3");
            }
            Some(secret_file)
        } else {
            None
        };

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                return SshTunnelStartOutcome::Failed(format!(
                    "Failed to launch `{SSH_BIN}`: {e}"
                ));
            }
        };

        let probe_url = format!("http://127.0.0.1:{local_port}/.well-known/t3/environment");
        let http_agent = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout(Duration::from_millis(800))
            .build();
        let deadline = Instant::now() + SSH_READY_TIMEOUT;
        let mut forwarding = false;

        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    let stderr = drain_child_stderr(&mut child);
                    let _ = fs::remove_file(&control_path);
                    if is_ssh_auth_failure(&stderr) {
                        return SshTunnelStartOutcome::NeedsPassword {
                            destination: target.destination(),
                            prompt: format!(
                                "Enter SSH password or passphrase for {}",
                                target.destination()
                            ),
                        };
                    }
                    let detail = stderr_or_else(stderr, || format!("ssh exited with {status}"));
                    return SshTunnelStartOutcome::Failed(format!(
                        "SSH tunnel to {} failed: {detail}",
                        target.destination()
                    ));
                }
                Ok(None) => {}
                Err(e) => {
                    kill_and_wait(&mut child);
                    let _ = fs::remove_file(&control_path);
                    return SshTunnelStartOutcome::Failed(format!(
                        "Failed while monitoring SSH tunnel: {e}"
                    ));
                }
            }

            if !forwarding && control_path.exists() {
                if let Err(err) = change_forward(
                    &target, &control_path, "forward", local_port, target.remote_port,
                ) {
                    kill_and_wait(&mut child);
                    let _ = fs::remove_file(&control_path);
                    return SshTunnelStartOutcome::Failed(err);
                }
                forwarding = true;
            }
            if forwarding && http_agent.get(&probe_url).call().is_ok() {
                spawn_stderr_drain(&mut child);
                self.target = Some(target);
                self.local_port = Some(local_port);
                self.control_path = Some(control_path);
                self.primary = Some(child);
                return SshTunnelStartOutcome::Ready(self.active_info().unwrap());
            }

            if Instant::now() >= deadline {
                kill_and_wait(&mut child);
                let stderr = drain_child_stderr(&mut child);
                let _ = fs::remove_file(&control_path);
                let suffix = stderr_or_else(stderr, || {
                    format!(
                        "Make sure T3 Code server is running on remote port {}.",
                        target.remote_port
                    )
                });
                return SshTunnelStartOutcome::Failed(format!(
                    "Timed out waiting for T3 Code over SSH tunnel ({}). {suffix}",
                    target.destination()
                ));
            }
            std::thread::sleep(SSH_PROBE_INTERVAL);
        }
    }

    pub fn add_port_forward(&mut self, remote_port: u16) -> Result<ActiveSshTunnelInfo, String> {
        if remote_port == 0 {
            return Err("Remote port must be between 1 and 65535.".to_owned());
        }
        let (Some(target), Some(path)) = (&self.target, &self.control_path) else {
            return Err("No active SSH tunnel to forward ports over.".to_owned());
        };
        if let std::collections::hash_map::Entry::Vacant(entry) = self.forwards.entry(remote_port) {
            let local_port = allocate_loopback_port()?;
            change_forward(target, path, "forward", local_port, remote_port)?;
            entry.insert(local_port);
        }
        Ok(self.active_info().unwrap())
    }

    pub fn remove_port_forward(&mut self, remote_port: u16) -> Result<Option<ActiveSshTunnelInfo>, String> {
        if !self.is_primary_alive() {
            self.forwards.remove(&remote_port);
            return Ok(self.active_info());
        }
        if let (Some(target), Some(path), Some(&local_port)) =
            (&self.target, &self.control_path, self.forwards.get(&remote_port))
        {
            change_forward(target, path, "cancel", local_port, remote_port)?;
            self.forwards.remove(&remote_port);
        }
        Ok(self.active_info())
    }
}

impl Default for SshTunnelManager {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for SshTunnelManager {
    fn drop(&mut self) {
        self.close_all();
        let _ = fs::remove_dir_all(&self.runtime_dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_openssh_config_with_includes_quotes_wildcards_and_known_hosts() {
        let dir = std::env::temp_dir().join(format!(
            "r3-ssh-test-{}",
            uuid::Uuid::new_v4()
        ));
        let ssh_dir = dir.join(".ssh");
        let conf_d = ssh_dir.join("config.d");
        fs::create_dir_all(&conf_d).unwrap();

        fs::write(
            ssh_dir.join("config"),
            r#"
# Top-level include
Include config.d/*.conf

Host prod-box staging-*
    HostName=10.20.30.40 # inline comment
    User "deploy"
    Port = 2222
    IdentityFile "~/.ssh/id_prod"

Host *.internal
    User ops

Host dev.internal
    HostName %h.corp.local
"#,
        )
        .unwrap();

        fs::write(
            conf_d.join("01-gpu.conf"),
            r#"
Host gpu-1
    HostName 192.168.1.99
    User ml
"#,
        )
        .unwrap();

        fs::write(
            ssh_dir.join("known_hosts"),
            r#"
|1|hashed=|secret ssh-ed25519 AAAA
[bastion.example.com]:2200 ssh-ed25519 AAAA
192.168.1.99 ssh-ed25519 AAAA
"#,
        )
        .unwrap();

        let hosts = discover_ssh_hosts(Some(&dir));
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(hosts.len(), 4);
        assert_eq!(hosts[0].alias, "gpu-1");
        assert_eq!(hosts[0].host_name.as_deref(), Some("192.168.1.99"));
        assert_eq!(hosts[0].user.as_deref(), Some("ml"));
        assert_eq!(hosts[0].source, "config");

        assert_eq!(hosts[1].alias, "prod-box");
        assert_eq!(hosts[1].host_name.as_deref(), Some("10.20.30.40"));
        assert_eq!(hosts[1].user.as_deref(), Some("deploy"));
        assert_eq!(hosts[1].port, Some(2222));
        assert_eq!(hosts[1].identity_file.as_deref(), Some("~/.ssh/id_prod"));

        assert_eq!(hosts[2].alias, "dev.internal");
        assert_eq!(hosts[2].host_name.as_deref(), Some("dev.internal.corp.local"));
        assert_eq!(hosts[2].user.as_deref(), Some("ops"));

        // `192.168.1.99` is already covered by `gpu-1`, hashed entries skipped, bastion included.
        assert_eq!(hosts[3].alias, "bastion.example.com");
        assert_eq!(hosts[3].port, Some(2200));
        assert_eq!(hosts[3].source, "known_hosts");
    }

    #[test]
    fn ssh_target_parse_rejects_option_injection_and_parses_user_port() {
        assert!(SshTunnelTarget::parse("-oProxyCommand=evil", "", "").is_err());
        assert!(SshTunnelTarget::parse("user@-badhost", "", "").is_err());
        assert!(SshTunnelTarget::parse("host with space", "", "").is_err());

        let parsed = SshTunnelTarget::parse("alice@gpu.local:2222", "", "4000").unwrap();
        assert_eq!(parsed.user.as_deref(), Some("alice"));
        assert_eq!(parsed.host, "gpu.local");
        assert_eq!(parsed.ssh_port, Some(2222));
        assert_eq!(parsed.remote_port, 4000);

        let args = build_ssh_tunnel_args(&parsed, 54321, 4000, true, None, true);
        assert!(args.contains(&"127.0.0.1:54321:127.0.0.1:4000".to_owned()));
        assert!(args.contains(&"BatchMode=yes".to_owned()));
        assert_eq!(&args[args.len() - 2..], &["--".to_owned(), "alice@gpu.local".to_owned()]);
    }

    #[test]
    fn ssh_master_suppresses_config_forwards_and_control_requests_only_touch_one_port() {
        let target = SshTunnelTarget::parse("alice@gpu.local:2222", "", "4000").unwrap();
        let socket = Path::new("/tmp/r3-test-control");
        for batch in [true, false] {
            let args = build_ssh_tunnel_args(&target, 54321, 4000, batch, Some(socket), true);
            let forward = args.iter().position(|arg| arg == "-L").unwrap();
            for option in [
                "ClearAllForwardings=yes", "ForwardAgent=no", "ForwardX11=no",
                "PermitLocalCommand=no", "Tunnel=no", "ExitOnForwardFailure=yes",
                "ConnectTimeout=10", "ServerAliveInterval=15", "ServerAliveCountMax=3",
                "RemoteCommand=none", "RequestTTY=no",
                if batch { "BatchMode=yes" } else { "BatchMode=no" },
            ] {
                assert!(args[..forward].windows(2).any(|pair| pair == ["-o", option]), "{option}");
            }
            assert_eq!(args[forward + 1], "127.0.0.1:54321:127.0.0.1:4000");
        }
        for action in ["forward", "cancel"] {
            let command = forward_command(&target, socket, action, 54321, 4000);
            let args: Vec<_> = command.get_args().collect();
            assert_eq!(
                args,
                ["-F", "none", "-S", "/tmp/r3-test-control", "-O", action, "-L",
                 "127.0.0.1:54321:127.0.0.1:4000", "--", "alice@gpu.local"]
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn openssh_effective_config_isolates_the_requested_listener() {
        // -G only prints configuration. Supply synthetic forwards without consulting ~/.ssh.
        let target = SshTunnelTarget::parse("alice@gpu.local", "", "4000").unwrap();
        let socket = Path::new("/tmp/r3-test-control");
        let master = build_ssh_tunnel_args(&target, 54321, 4000, true, Some(socket), true);
        let effective_forwards = |cmd: &mut Command| {
            let output = cmd.output().unwrap();
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
            String::from_utf8(output.stdout).unwrap().lines()
                .filter(|line| ["localforward ", "remoteforward ", "dynamicforward "]
                    .iter().any(|prefix| line.starts_with(prefix)))
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        let mut config = Command::new("/usr/bin/ssh");
        config.args([
            "-G", "-F", "none",
            "-o", "LocalForward=13101 127.0.0.1:13102",
            "-o", "RemoteForward=13103 127.0.0.1:13104",
            "-o", "DynamicForward=13105",
        ]).args(master);
        assert!(effective_forwards(&mut config).is_empty());

        let request = forward_command(&target, socket, "forward", 54321, 4000);
        let mut config = Command::new("/usr/bin/ssh");
        config.arg("-G").args(request.get_args());
        let listeners = effective_forwards(&mut config);
        assert_eq!(listeners.len(), 1);
        assert_eq!(listeners[0].replace(['[', ']'], ""), "localforward 127.0.0.1:54321 127.0.0.1:4000");
    }

    #[cfg(unix)]
    #[test]
    fn askpass_only_consumes_the_secret_for_matching_authentication_prompts() {
        let manager = SshTunnelManager::new();
        let dir = &manager.runtime_dir;
        let helper = ensure_askpass_helper(dir).unwrap();
        let ask = |file: &TempAskpassSecret,
                   prompt: &str,
                   dest: &str,
                   hint: &str,
                   allow_bare: bool| {
            Command::new(&helper)
                .env("R3_SSH_AUTH_SECRET_FILE", &file.path)
                .env("R3_SSH_EXPECTED_HOST", "gpu.local")
                .env("R3_SSH_EXPECTED_DEST", dest)
                .env("R3_SSH_ALLOW_BARE_PROMPT", if allow_bare { "1" } else { "0" })
                .env(
                    "R3_SSH_EXPECTED_KEY_PATH",
                    "/home/alice/.ssh/id_ed25519\n/home/alice/.ssh/fingerprint_key",
                )
                .env("SSH_ASKPASS_PROMPT", hint)
                .arg(prompt)
                .output()
                .unwrap()
        };
        let dest = "alice@gpu.local";
        let secret = "a test passphrase $with 'quotes'";
        let file = TempAskpassSecret::create(dir, secret).unwrap();
        for (prompt, hint, allow_bare) in [
            ("The authenticity of host 'gpu.local' can't be established.", "", true),
            ("Are you sure you want to continue connecting (yes/no)?", "", true),
            ("Password:", "confirm", true),
            ("Confirm password:", "", true),
            ("Password:", "", false),
            ("PASSPHRASE:", "", false),
            ("alice@jump.example's password:", "", true),
            ("alice@gpu.local.example's password:", "", true),
            ("bob@gpu.local's password:", "", true),
            ("(alice@jump.example) Password:", "", true),
            ("(alice@gpu.local) Password for mallory@jump.example:", "", true),
            ("alice@jump.example's passphrase:", "", true),
            ("alice@gpu.local's password:\nPassword:", "", true),
            ("Verification code:", "", true),
            ("", "", true),
        ] {
            let output = ask(&file, prompt, dest, hint, allow_bare);
            assert_eq!(output.status.code(), Some(1), "{prompt} (bare={allow_bare})");
            assert!(output.stdout.is_empty(), "{prompt}");
            assert_eq!(fs::read_to_string(&file.path).unwrap(), secret);
        }
        for (prompt, expected, allow_bare) in [
            ("alice@GPU.local's PaSsWoRd: ", dest, false),
            ("(alice@gpu.local) Password:", dest, false),
            ("(alice@gpu.local) Password for alice@gpu.local:", dest, false),
            ("alice@gpu.local's password:", "gpu.local", false),
            ("Password:", dest, true),
            ("Enter passphrase for key '/home/alice/.ssh/id_ed25519': ", dest, false),
            ("Enter passphrase for key '/home/alice/.ssh/fingerprint_key': ", dest, false),
            ("PASSPHRASE:", dest, true),
        ] {
            let file = TempAskpassSecret::create(dir, secret).unwrap();
            let output = ask(&file, prompt, expected, "", allow_bare);
            assert!(output.status.success(), "{prompt}");
            assert_eq!(output.stdout, format!("{secret}\n").as_bytes());
            assert!(!file.path.exists());
            let replay = ask(&file, prompt, expected, "", allow_bare);
            assert_eq!(replay.status.code(), Some(1));
            assert!(replay.stdout.is_empty());
        }
    }

    #[cfg(unix)]
    #[test]
    fn askpass_unlocks_only_the_key_this_server_uses() {
        let manager = SshTunnelManager::new();
        let dir = &manager.runtime_dir;
        let helper = ensure_askpass_helper(dir).unwrap();
        let ask = |file: &TempAskpassSecret, prompt: &str, key_path: Option<&str>| {
            let mut cmd = Command::new(&helper);
            cmd.env("R3_SSH_AUTH_SECRET_FILE", &file.path)
                .env("R3_SSH_EXPECTED_HOST", "gpu.local")
                .env("R3_SSH_EXPECTED_DEST", "alice@gpu.local")
                .env("R3_SSH_ALLOW_BARE_PROMPT", "0")
                .env_remove("R3_SSH_EXPECTED_KEY_PATH")
                .arg(prompt);
            if let Some(path) = key_path {
                cmd.env("R3_SSH_EXPECTED_KEY_PATH", path);
            }
            cmd.output().unwrap()
        };
        let key = "/Users/alice/.ssh/Work Keys/id_ed25519";
        let both = format!("/Users/alice/.ssh/id_rsa\n{key}");
        let secret = "the passphrase";

        for (prompt, expected) in [
            // What a jump host's keyboard-interactive question can say, in any OpenSSH version.
            ("Enter passphrase for key 'anything': ", Some(key)),
            ("Enter passphrase for key '/Users/alice/.ssh/id_ed25519': ", Some(key)),
            ("Enter passphrase for key '/users/alice/.ssh/work keys/id_ed25519': ", Some(key)),
            ("Enter passphrase for key '/Users/alice/.ssh/Work Keys/id_ed25519.old': ", Some(key)),
            ("Enter passphrase for key '/Users/alice/.ssh/*': ", Some(key)),
            ("Enter passphrase for key '*': ", Some(key)),
            ("Enter passphrase for key '': ", Some(key)),
            ("Enter passphrase for key 'x' or '/Users/alice/.ssh/Work Keys/id_ed25519': ", Some(key)),
            (
                "(alice@jump.example) Enter passphrase for key '/Users/alice/.ssh/Work Keys/id_ed25519': ",
                Some(key),
            ),
            // With nothing to compare to, even the right one is refused.
            ("Enter passphrase for key '/Users/alice/.ssh/Work Keys/id_ed25519': ", None),
            ("Enter passphrase for key '/Users/alice/.ssh/Work Keys/id_ed25519': ", Some("")),
            ("Enter passphrase for key '': ", Some("")),
        ] {
            let file = TempAskpassSecret::create(dir, secret).unwrap();
            let output = ask(&file, prompt, expected);
            assert_eq!(output.status.code(), Some(1), "{prompt} ({expected:?})");
            assert!(output.stdout.is_empty(), "{prompt}");
            assert!(file.path.exists(), "the real question can still be answered: {prompt}");
        }
        for expected in [key, both.as_str()] {
            let file = TempAskpassSecret::create(dir, secret).unwrap();
            let output = ask(&file, &format!("Enter passphrase for key '{key}': "), Some(expected));
            assert!(output.status.success());
            assert_eq!(output.stdout, format!("{secret}\n").as_bytes());
        }
    }

    #[cfg(unix)]
    #[test]
    fn only_locked_identity_files_can_be_asked_about() {
        // Short enough for OpenSSH to show the whole path.
        let dir = PathBuf::from(format!("/tmp/r3-keys-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();
        let openssh = |body: &str| {
            let kind = "OPENSSH PRIVATE KEY";
            format!("-----BEGIN {kind}-----\n{body}\n-----END {kind}-----\n")
        };
        // `openssh-key-v1`, then the cipher's name: `aes256-ctr`, and `none`.
        fs::write(dir.join("locked"), openssh("b3BlbnNzaC1rZXktdjEAAAAACmFlczI1Ni1jdHI=")).unwrap();
        fs::write(dir.join("open"), openssh("b3BlbnNzaC1rZXktdjEAAAAABG5vbmU=")).unwrap();
        fs::write(
            dir.join("gpu-deploy"),
            concat!("-----BEGIN ", "ENCRYPTED PRIVATE KEY-----\n"),
        )
        .unwrap();
        let cfg = dir.join("config");
        let d = dir.display();
        fs::write(
            &cfg,
            format!(
                "Host gpu\n    HostName 10.0.0.9\n    User deploy\n    IdentityFile {d}/locked\n    \
                 IdentityFile {d}/open\n    IdentityFile {d}/missing\n    IdentityFile {d}/%n-%r\n"
            ),
        )
        .unwrap();

        let target = SshTunnelTarget::parse("gpu", "", "3773").unwrap();
        let expected = resolve_ssh_askpass_expectation(&target, Some(&cfg));
        assert_eq!(expected.key_paths, [format!("{d}/locked"), format!("{d}/gpu-deploy")]);

        let missing = resolve_ssh_askpass_expectation(&target, Some(&dir.join("no-config")));
        assert!(missing.key_paths.is_empty(), "nothing is expected when OpenSSH can't say");

        let long = format!("/{}", "k".repeat(150));
        assert_eq!(shown_key_path(&long).len(), 100);
        assert_eq!(expand_identity_path("~other/key", "h", "h", "22", "u"), None);
        assert_eq!(expand_identity_path("/k/%h-%p%%", "h", "n", "22", "u").as_deref(), Some("/k/h-22%"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn resolve_ssh_askpass_expectation_handles_aliases_hostkeyalias_and_proxyjump() {
        let dir = std::env::temp_dir().join(format!("r3-ssh-resolve-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let cfg = dir.join("config");
        fs::write(
            &cfg,
            r#"
Host prod-box
    HostName 127.0.0.1
    User deploy

Host aliased-key
    HostName 10.0.0.5
    HostKeyAlias my-key-alias
    User ops

Host behind-jump
    HostName 10.0.0.9
    User ml
    ProxyJump bastion.example
"#,
        )
        .unwrap();

        let t1 = SshTunnelTarget::parse("prod-box", "", "3773").unwrap();
        let e1 = resolve_ssh_askpass_expectation(&t1, Some(&cfg));
        assert_eq!(e1.host, "127.0.0.1");
        assert_eq!(e1.dest, "deploy@127.0.0.1");
        assert!(e1.allow_bare_prompt);

        let t2 = SshTunnelTarget::parse("aliased-key", "", "3773").unwrap();
        let e2 = resolve_ssh_askpass_expectation(&t2, Some(&cfg));
        assert_eq!(e2.host, "my-key-alias");
        assert_eq!(e2.dest, "ops@my-key-alias");
        assert!(e2.allow_bare_prompt);

        let t3 = SshTunnelTarget::parse("behind-jump", "", "3773").unwrap();
        let e3 = resolve_ssh_askpass_expectation(&t3, Some(&cfg));
        assert_eq!(e3.host, "10.0.0.9");
        assert_eq!(e3.dest, "ml@10.0.0.9");
        assert!(!e3.allow_bare_prompt);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn remove_port_forward_clears_entry_when_master_is_gone() {
        let mut manager = SshTunnelManager::new();
        manager.target = Some(SshTunnelTarget::parse("alice@gpu.local", "", "3773").unwrap());
        manager.local_port = Some(41234);
        manager.control_path = Some(manager.runtime_dir.join("missing.sock"));
        manager.forwards.insert(8080, 51234);
        // Primary process is None (dead/gone), so cancel should remove the tracked forward cleanly.
        let info = manager.remove_port_forward(8080).unwrap().unwrap();
        assert!(info.forwards.is_empty());
        assert!(!manager.forwards.contains_key(&8080));
    }

    #[test]
    fn ssh_auth_failure_classifier_matches_openssh_messages() {
        assert!(is_ssh_auth_failure(
            "alice@host: Permission denied (publickey,password,keyboard-interactive)."
        ));
        assert!(!is_ssh_auth_failure(
            "sign_and_send_pubkey: signing failed for ED25519 from agent: agent refused operation"
        ));
        assert!(!is_ssh_auth_failure("ssh: connect to host foo port 22: Connection refused"));
    }

    #[test]
    fn askpass_uses_private_one_shot_secret_file_cleaned_on_drop() {
        let dir = std::env::temp_dir().join(format!("r3-ssh-askpass-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        ensure_askpass_helper(&dir).expect("write askpass helper");

        let secret_path = {
            let guard = TempAskpassSecret::create(&dir, "my-ssh-passphrase").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = fs::metadata(&guard.path).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o600, "askpass secret file must be 0600");
            }
            assert_eq!(fs::read_to_string(&guard.path).unwrap(), "my-ssh-passphrase");
            guard.path.clone()
        };
        assert!(
            !secret_path.exists(),
            "TempAskpassSecret must delete the secret file on drop"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn askpass_rejects_proxy_caller_without_control_socket() {
        let dir = std::env::temp_dir().join(format!("r3-ssh-proxy-caller-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let helper = ensure_askpass_helper(&dir).expect("write askpass helper");
        let secret = TempAskpassSecret::create(&dir, "dest-only-password").unwrap();

        // Simulate a ProxyJump child whose command line lacks r3's control socket, even though
        // the prompt matches `alice@target.example's password:`.
        let out = Command::new(&helper)
            .arg("alice@target.example's password:")
            .env("R3_SSH_EXPECTED_HOST", "target.example")
            .env("R3_SSH_EXPECTED_DEST", "alice@target.example")
            .env("R3_SSH_ALLOW_BARE_PROMPT", "0")
            .env("R3_SSH_CONTROL_SOCKET", "/tmp/r3-unique-control-socket.sock")
            .env("R3_SSH_AUTH_SECRET_FILE", &secret.path)
            .output()
            .expect("run askpass helper");
        assert!(!out.status.success(), "caller without control socket must be rejected");
        assert!(out.stdout.is_empty(), "must not emit secret to jump caller");
        assert!(secret.path.exists(), "secret file must remain intact for real destination");

        drop(secret);
        let _ = fs::remove_dir_all(&dir);
    }
}
