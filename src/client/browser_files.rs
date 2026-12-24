#![forbid(unsafe_code)]

//! Files that go into a page of the server's browser, and come out of it.

use std::fs;
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};

use super::browser_stream::Login;
use super::http::{SocketError, build_http_agent, classify_http_error};
use crate::protocol::redact_sensitive_text;

/// What fits into one answer to a page that asks for files.
const MAX_UPLOAD: u64 = 200 * 1024 * 1024;
/// Upper ceiling on a single downloaded file when `Content-Length` is missing or huge.
const MAX_DOWNLOAD: u64 = 512 * 1024 * 1024;

fn why(err: SocketError) -> String {
    match err {
        SocketError::Refused(why) | SocketError::Other(why) => redact_sensitive_text(&why),
    }
}

/// The name of a file as it goes into a header.
fn header_name(path: &Path) -> String {
    let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let clean = |c: char| match c {
        '"' => "%22".to_owned(),
        '\r' => "%0D".to_owned(),
        '\n' => "%0A".to_owned(),
        c => c.to_string(),
    };
    name.chars().map(clean).collect()
}

fn form(paths: &[PathBuf], boundary: &str) -> Result<Vec<u8>, String> {
    let mut form = Vec::new();
    let mut total_bytes: u64 = 0;
    for path in paths {
        let name = header_name(path);
        let cannot = |e: io::Error| format!("Could not read {name}: {e}");
        let file = fs::File::open(path).map_err(cannot)?;
        let meta = file.metadata().map_err(cannot)?;
        if !meta.is_file() {
            return Err(format!("Could not read {name}: not a regular file"));
        }
        let remaining = MAX_UPLOAD.saturating_sub(total_bytes);
        if meta.len() > remaining {
            return Err("Those files are too large to give to a page.".to_owned());
        }
        let mut bytes = Vec::with_capacity(meta.len().min(remaining) as usize);
        file.take(remaining.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(cannot)?;
        if bytes.len() as u64 > remaining {
            return Err("Those files are too large to give to a page.".to_owned());
        }
        total_bytes = total_bytes.saturating_add(bytes.len() as u64);
        form.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; \
                 filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
            )
            .as_bytes(),
        );
        form.extend_from_slice(&bytes);
        form.extend_from_slice(b"\r\n");
    }
    form.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    Ok(form)
}

/// Marks a downloaded file with macOS `com.apple.quarantine` so Gatekeeper checks it on first open
/// even when `r3` is run outside an app bundle.
#[cfg(target_os = "macos")]
fn mark_quarantined(path: &Path) {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let value = format!("0081;{secs:08x};r3;");
    let _ = std::process::Command::new("/usr/bin/xattr")
        .args(["-w", "com.apple.quarantine", &value])
        .arg(path)
        .output();
}

#[cfg(not(target_os = "macos"))]
fn mark_quarantined(_path: &Path) {}

/// Gives a page the files it asked for. With none, its question is taken back.
pub(super) fn give(
    login: &Login,
    (thread_id, tab_id): (&str, &str),
    request: &str,
    paths: &[PathBuf],
) -> Result<(), String> {
    let boundary = format!("r3-{}", uuid::Uuid::new_v4().simple());
    let form = form(paths, &boundary)?;
    let query = [("threadId", thread_id), ("tabId", tab_id), ("chooser", request)];
    let url = login.media_url("upload", &query).map_err(why)?;
    // Large files take a while to arrive in the page.
    build_http_agent(8, 120)
        .post(url.as_str())
        .set("content-type", &format!("multipart/form-data; boundary={boundary}"))
        .send_bytes(&form)
        .map_err(|e| redact_sensitive_text(&classify_http_error(e).message()))?;
    Ok(())
}

/// Saves what a page downloaded. The file only gets its name once it is whole.
pub(super) fn save(
    login: &Login,
    (thread_id, tab_id): (&str, &str),
    download: &str,
    to: &Path,
) -> Result<(), String> {
    let query = [("threadId", thread_id), ("tabId", tab_id), ("id", download)];
    let url = login.media_url("download", &query).map_err(why)?;
    let answer = build_http_agent(8, 60)
        .get(url.as_str())
        // Its length has to be that of the file.
        .set("accept-encoding", "identity")
        .call()
        .map_err(|e| redact_sensitive_text(&classify_http_error(e).message()))?;
    let said: Option<u64> = answer.header("content-length").and_then(|n| n.parse().ok());
    if said.is_some_and(|n| n > MAX_DOWNLOAD) {
        return Err("Could not save the file: download exceeds size limit".to_owned());
    }
    let cap = said.map_or(MAX_DOWNLOAD, |n| n.min(MAX_DOWNLOAD));
    let parent = to.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    let part = parent.join(format!(".r3-download-{}.part", uuid::Uuid::new_v4().simple()));
    let mut created_part = false;
    let written = (|| {
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&part)?;
        created_part = true;
        // One byte more than was promised (or over the size cap) fails cleanly.
        let mut body = answer.into_reader().take(cap.saturating_add(1));
        let written = io::copy(&mut body, &mut file)?;
        if written > MAX_DOWNLOAD {
            return Err(io::Error::other("download exceeds size limit"));
        }
        if said.is_some_and(|said| said != written) {
            return Err(io::Error::other("the download stopped halfway"));
        }
        file.flush()?;
        drop(file);
        fs::rename(&part, to)?;
        created_part = false;
        mark_quarantined(to);
        Ok(())
    })();
    written.map_err(|e| {
        if created_part {
            let _ = fs::remove_file(&part);
        }
        format!("Could not save the file: {e}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_go_out_as_a_form() {
        let dir = std::env::temp_dir().join(format!("r3-browser-files-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a\"b.txt");
        fs::write(&path, "hello").unwrap();
        let sent = String::from_utf8(form(&[path], "edge").unwrap()).unwrap();
        assert_eq!(
            sent,
            "--edge\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a%22b.txt\"\r\n\
             Content-Type: application/octet-stream\r\n\r\nhello\r\n--edge--\r\n"
        );
        assert_eq!(form(&[], "edge").unwrap(), b"--edge--\r\n");
        assert!(form(&[dir.join("gone")], "edge").unwrap_err().starts_with("Could not read gone"));
        // Non-regular files (such as directories) must be refused.
        assert!(form(std::slice::from_ref(&dir), "edge").unwrap_err().contains("not a regular file"));
        fs::remove_dir_all(dir).unwrap();
    }
}
