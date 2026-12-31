#![forbid(unsafe_code)]

use std::collections::HashSet;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::protocol::{EnvironmentDescriptor, is_loopback_host};
use crate::t3_connect::read_json_bounded;

const MAX_DESCRIPTOR_JSON_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredLocalServer {
    pub base_dir: PathBuf,
    pub origin: String,
    pub pid: u32,
    pub environment_id: String,
    pub label: String,
    pub server_version: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServerRuntimeRecord {
    #[serde(default)]
    pid: u32,
    #[serde(default)]
    port: u16,
    #[serde(default)]
    origin: Option<String>,
    #[serde(default)]
    server_version: Option<String>,
}

pub struct ManagedLocalServer {
    pub base_url: String,
    pub bearer_token: String,
    pub base_dir: PathBuf,
    child: Child,
}

impl ManagedLocalServer {
    pub fn start(base_dir: Option<PathBuf>) -> Result<Self, String> {
        let t3_bin = find_t3_binary().ok_or_else(|| {
            "Could not find `t3` CLI on PATH or in ~/.local/bin/t3. Install `t3` or connect to an existing server URL."
                .to_owned()
        })?;

        let port = pick_free_port()?;
        let data_dir = base_dir.unwrap_or_else(default_managed_base_dir);
        std::fs::create_dir_all(&data_dir).map_err(|e| {
            format!(
                "Failed to create local server dir {}: {e}",
                data_dir.display()
            )
        })?;
        tighten_private_dir(&data_dir);

        let mut child = Command::new(&t3_bin)
            .arg("serve")
            .arg("--base-dir")
            .arg(&data_dir)
            .arg("--host")
            .arg("127.0.0.1")
            .arg("--port")
            .arg(port.to_string())
            .arg("--no-browser")
            .env_remove("T3CODE_TOKEN")
            .env_remove("T3CODE_DEV_AUTH_TOKEN")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Failed to spawn `{}`: {e}", t3_bin.display()))?;

        let base_url = format!("http://127.0.0.1:{port}");
        let agent = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout_connect(Duration::from_millis(500))
            .timeout_read(Duration::from_secs(1))
            .build();
        let ready_url = format!("{base_url}/.well-known/t3/environment");
        let deadline = Instant::now() + Duration::from_secs(15);

        let mut ready = false;
        while Instant::now() < deadline {
            if let Ok(Some(status)) = child.try_wait() {
                return Err(format!("Local `t3 serve` exited early with {status}."));
            }
            if agent.get(&ready_url).call().is_ok() {
                ready = true;
                break;
            }
            thread::sleep(Duration::from_millis(120));
        }

        if !ready {
            kill_and_wait(&mut child);
            return Err("Timed out waiting for local `t3 serve` to become ready.".to_owned());
        }

        let bearer_token = issue_local_session_token(&t3_bin, &data_dir)
            .inspect_err(|_| kill_and_wait(&mut child))?;

        Ok(Self {
            base_url,
            bearer_token,
            base_dir: data_dir,
            child,
        })
    }

    pub fn stop(&mut self) {
        kill_and_wait(&mut self.child);
    }
}

fn kill_and_wait(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

impl Drop for ManagedLocalServer {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(unix)]
fn tighten_private_dir(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
}

#[cfg(not(unix))]
fn tighten_private_dir(_dir: &Path) {}

pub fn find_t3_binary() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("T3CODE_CLI_BIN") {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let local = PathBuf::from(home).join(".local/bin/t3");
        if local.is_file() {
            return Some(local);
        }
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(if cfg!(windows) { "t3.exe" } else { "t3" });
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn default_managed_base_dir() -> PathBuf {
    // Keep isolated from `~/.t3/userdata` (used by the Electron desktop install).
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(std::env::temp_dir)
        .join("r3")
        .join("server-home")
}

fn pick_free_port() -> Result<u16, String> {
    let listener =
        TcpListener::bind("127.0.0.1:0").map_err(|e| format!("Failed to bind local port: {e}"))?;
    Ok(listener
        .local_addr()
        .map_err(|e| format!("Failed to inspect local port: {e}"))?
        .port())
}

fn parse_issued_token(stdout: &str) -> Result<String, String> {
    for line in stdout.lines() {
        if let Some(tok) = line.strip_prefix("Token:") {
            let trimmed = tok.trim();
            if !trimmed.is_empty() {
                return Ok(trimmed.to_owned());
            }
        }
    }
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(stdout)
        && let Some(tok) = val.get("token").and_then(serde_json::Value::as_str)
        && !tok.trim().is_empty()
    {
        return Ok(tok.trim().to_owned());
    }
    Err("Could not parse token from `t3 auth session issue` output.".to_owned())
}

fn issue_local_session_token(t3_bin: &Path, base_dir: &Path) -> Result<String, String> {
    let out = Command::new(t3_bin)
        .arg("auth")
        .arg("session")
        .arg("issue")
        .arg("--base-dir")
        .arg(base_dir)
        .arg("--label")
        .arg("r3")
        .env_remove("T3CODE_TOKEN")
        .env_remove("T3CODE_DEV_AUTH_TOKEN")
        .output()
        .map_err(|e| format!("Failed to issue local session token: {e}"))?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("`t3 auth session issue` failed: {}", stderr.trim()));
    }

    let stdout = String::from_utf8_lossy(&out.stdout);
    parse_issued_token(&stdout)
}

/// Issue a scoped bearer token for an already-running local `t3 serve` via the sanctioned `t3` CLI.
pub fn issue_token_for_existing_server(base_dir: &Path) -> Result<String, String> {
    let t3_bin = find_t3_binary().ok_or_else(|| {
        "Could not find `t3` CLI on PATH or in ~/.local/bin/t3. Paste a pairing code from `t3 pair` instead."
            .to_owned()
    })?;
    issue_local_session_token(&t3_bin, base_dir)
}

/// Strictly read-only discovery of already-running local `t3 serve` instances (e.g. Electron host or `t3 up`).
/// Never writes to `~/.t3/userdata` and only probes verified loopback origins with redirects disabled.
pub fn discover_local_servers() -> Vec<DiscoveredLocalServer> {
    let mut dirs = Vec::new();
    if let Some(custom) = std::env::var_os("T3CODE_HOME")
        && !custom.is_empty()
    {
        dirs.push(PathBuf::from(custom));
    }
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join(".t3"));
    }
    dirs.push(default_managed_base_dir());
    discover_local_servers_in(&dirs)
}

pub fn discover_local_servers_in(base_dirs: &[PathBuf]) -> Vec<DiscoveredLocalServer> {
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(Duration::from_millis(350))
        .timeout_read(Duration::from_millis(800))
        .build();

    let mut seen_dirs = HashSet::new();
    let mut seen_env_ids = HashSet::new();
    let mut found = Vec::new();

    for base_dir in base_dirs {
        if !seen_dirs.insert(base_dir.clone()) {
            continue;
        }
        let runtime_path = base_dir.join("userdata").join("server-runtime.json");
        let Ok(raw) = std::fs::read_to_string(&runtime_path) else {
            continue;
        };
        let Ok(record) = serde_json::from_str::<ServerRuntimeRecord>(&raw) else {
            continue;
        };
        if !is_recorded_pid_alive(record.pid) {
            continue;
        }
        let origin = record
            .origin
            .filter(|s| !s.trim().is_empty())
            .or_else(|| (record.port > 0).then(|| format!("http://127.0.0.1:{}", record.port)));
        let Some(origin) = origin else {
            continue;
        };
        let origin = origin.trim().trim_end_matches('/').to_owned();
        let Ok(parsed_origin) = url::Url::parse(&origin) else {
            continue;
        };
        if parsed_origin.scheme() != "http"
            || !parsed_origin.username().is_empty()
            || parsed_origin.password().is_some()
            || !parsed_origin.host_str().is_some_and(is_loopback_host)
        {
            continue;
        }

        let probe_url = format!("{origin}/.well-known/t3/environment");
        let Ok(resp) = agent.get(&probe_url).call() else {
            continue;
        };
        let Ok(desc) = read_json_bounded::<EnvironmentDescriptor>(resp, MAX_DESCRIPTOR_JSON_BYTES) else {
            continue;
        };
        if desc.environment_id.is_empty() || !seen_env_ids.insert(desc.environment_id.clone()) {
            continue;
        }

        found.push(DiscoveredLocalServer {
            base_dir: base_dir.clone(),
            origin,
            pid: record.pid,
            environment_id: desc.environment_id,
            label: if desc.label.trim().is_empty() {
                "Local T3 Server".to_owned()
            } else {
                desc.label
            },
            server_version: (!desc.server_version.is_empty())
                .then_some(desc.server_version)
                .or(record.server_version),
        });
    }

    found
}

/// Checks that a recorded local-server PID is still alive so stale `server-runtime.json` files
/// cannot trick auto-connect into talking to an unrelated listener that recycled the same port.
fn is_recorded_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    if pid == std::process::id() {
        return true;
    }
    #[cfg(target_os = "linux")]
    {
        Path::new(&format!("/proc/{pid}")).exists()
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        Command::new("/bin/kill")
            .args(["-0", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn parses_text_and_json_session_tokens() {
        let text = "Issued bearer access token 123\nToken: eyJ2Ijox.sig\nSubject: cli\n";
        assert_eq!(parse_issued_token(text).unwrap(), "eyJ2Ijox.sig");

        let json_out = r#"{"token":"eyJjson.tok","sessionId":"sid-1"}"#;
        assert_eq!(parse_issued_token(json_out).unwrap(), "eyJjson.tok");

        assert!(parse_issued_token("no token here").is_err());
    }

    #[test]
    fn discovers_running_local_server_from_runtime_json_and_rejects_remote_origins() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback probe");
        let port = listener.local_addr().unwrap().port();
        let srv = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let body = r#"{"environmentId":"env-live-local","label":"Host Mac Studio","serverVersion":"0.1.16"}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let root = std::env::temp_dir().join(format!("t3-rune-discover-{}", uuid::Uuid::new_v4()));
        let valid_home = root.join("valid");
        let remote_home = root.join("remote");
        std::fs::create_dir_all(valid_home.join("userdata")).unwrap();
        std::fs::create_dir_all(remote_home.join("userdata")).unwrap();
        let live_pid = std::process::id();
        std::fs::write(
            valid_home.join("userdata/server-runtime.json"),
            format!(r#"{{"version":1,"pid":{live_pid},"port":{port},"origin":"http://127.0.0.1:{port}"}}"#),
        )
        .unwrap();
        std::fs::write(
            remote_home.join("userdata/server-runtime.json"),
            format!(r#"{{"version":1,"pid":{live_pid},"port":443,"origin":"https://evil.example.com"}}"#),
        )
        .unwrap();

        let discovered = discover_local_servers_in(&[valid_home.clone(), remote_home]);
        let _ = srv.join();
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(discovered.len(), 1);
        assert_eq!(discovered[0].environment_id, "env-live-local");
        assert_eq!(discovered[0].label, "Host Mac Studio");
        assert_eq!(discovered[0].origin, format!("http://127.0.0.1:{port}"));
        assert_eq!(discovered[0].base_dir, valid_home);
    }

    #[test]
    fn discover_local_servers_skips_dead_pid_records() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback probe");
        let port = listener.local_addr().unwrap().port();
        let root = std::env::temp_dir().join(format!("t3-rune-deadpid-{}", uuid::Uuid::new_v4()));
        let stale_home = root.join("stale");
        std::fs::create_dir_all(stale_home.join("userdata")).unwrap();
        // Record a dead PID pointing at a live listener; discovery must skip it without probing.
        std::fs::write(
            stale_home.join("userdata/server-runtime.json"),
            format!(r#"{{"version":1,"pid":99999999,"port":{port},"origin":"http://127.0.0.1:{port}"}}"#),
        )
        .unwrap();

        let discovered = discover_local_servers_in(&[stale_home]);
        let _ = std::fs::remove_dir_all(&root);
        drop(listener);
        assert!(
            discovered.is_empty(),
            "stale server-runtime.json with a dead PID must not be discovered"
        );
    }
}
