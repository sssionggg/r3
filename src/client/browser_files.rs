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
    let name = path.file_name().map(|name| name.to_string_lossy()).unwrap_or_default();
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        match c {
            '"' => out.push_str("%22"),
            '\r' => out.push_str("%0D"),
            '\n' => out.push_str("%0A"),
            c => out.push(c),
        }
    }
    out
}

enum PartChunk {
    Bytes { data: Vec<u8>, pos: usize },
    File { file: fs::File, remaining: u64 },
}

/// Streams a multipart/form-data upload straight from open files without buffering up to 200 MiB
/// in memory.
struct MultipartReader {
    chunks: std::collections::VecDeque<PartChunk>,
    content_length: u64,
}

impl MultipartReader {
    fn new(paths: &[PathBuf], boundary: &str) -> Result<Self, String> {
        let mut chunks = std::collections::VecDeque::with_capacity(paths.len() * 3 + 1);
        let mut total_bytes: u64 = 0;
        let mut content_length: u64 = 0;
        for path in paths {
            let name = header_name(path);
            let cannot = |e: io::Error| format!("Could not read {name}: {e}");
            let file = fs::File::open(path).map_err(cannot)?;
            let meta = file.metadata().map_err(cannot)?;
            if !meta.is_file() {
                return Err(format!("Could not read {name}: not a regular file"));
            }
            let remaining = MAX_UPLOAD.saturating_sub(total_bytes);
            let file_len = meta.len();
            if file_len > remaining {
                return Err("Those files are too large to give to a page.".to_owned());
            }
            total_bytes = total_bytes.saturating_add(file_len);
            let header = format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; \
                 filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
            )
            .into_bytes();
            content_length = content_length
                .saturating_add(header.len() as u64)
                .saturating_add(file_len)
                .saturating_add(2);
            chunks.push_back(PartChunk::Bytes { data: header, pos: 0 });
            if file_len > 0 {
                chunks.push_back(PartChunk::File { file, remaining: file_len });
            }
            chunks.push_back(PartChunk::Bytes { data: b"\r\n".to_vec(), pos: 0 });
        }
        let closing = format!("--{boundary}--\r\n").into_bytes();
        content_length = content_length.saturating_add(closing.len() as u64);
        chunks.push_back(PartChunk::Bytes { data: closing, pos: 0 });
        Ok(Self { chunks, content_length })
    }

    fn content_length(&self) -> u64 {
        self.content_length
    }
}

impl io::Read for MultipartReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        while let Some(front) = self.chunks.front_mut() {
            match front {
                PartChunk::Bytes { data, pos } => {
                    let avail = &data[*pos..];
                    if avail.is_empty() {
                        self.chunks.pop_front();
                        continue;
                    }
                    let n = avail.len().min(buf.len());
                    buf[..n].copy_from_slice(&avail[..n]);
                    *pos += n;
                    if *pos == data.len() {
                        self.chunks.pop_front();
                    }
                    return Ok(n);
                }
                PartChunk::File { file, remaining } => {
                    if *remaining == 0 {
                        self.chunks.pop_front();
                        continue;
                    }
                    let want = (*remaining).min(buf.len() as u64) as usize;
                    let n = file.read(&mut buf[..want])?;
                    if n == 0 {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "file shrank while uploading",
                        ));
                    }
                    *remaining -= n as u64;
                    if *remaining == 0 {
                        self.chunks.pop_front();
                    }
                    return Ok(n);
                }
            }
        }
        Ok(0)
    }
}

#[cfg(test)]
fn form(paths: &[PathBuf], boundary: &str) -> Result<Vec<u8>, String> {
    let mut reader = MultipartReader::new(paths, boundary)?;
    let expected = reader.content_length();
    let mut out = Vec::new();
    reader.read_to_end(&mut out).map_err(|e| e.to_string())?;
    assert_eq!(out.len() as u64, expected, "content-length matches streamed bytes");
    Ok(out)
}

/// Marks a downloaded file with macOS `com.apple.quarantine` so Gatekeeper checks it on first open
/// even when `r3` is run outside an app bundle. Unexpected failures abort before the file is published
/// at its final path. `false` when the disk can't keep the mark, as some network and USB ones can't:
/// the file is fine there, but the user has to hear that macOS won't check it.
#[cfg(target_os = "macos")]
fn mark_quarantined(path: &Path) -> io::Result<bool> {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let value = format!("0081;{secs:08x};r3;");
    let done = std::process::Command::new("/usr/bin/xattr")
        .args(["-w", "com.apple.quarantine", &value, "--"])
        .arg(path)
        .output()?;
    if done.status.success() {
        return Ok(true);
    }
    let stderr = String::from_utf8_lossy(&done.stderr).trim().to_owned();
    if is_xattr_unsupported(&stderr, path) {
        eprintln!("[r3] filesystem does not support quarantine xattr: {stderr}");
        return Ok(false);
    }
    Err(io::Error::other(if stderr.is_empty() {
        format!("could not apply macOS quarantine attribute ({})", done.status)
    } else {
        format!("could not apply macOS quarantine attribute: {stderr}")
    }))
}

/// Whether `xattr` failed because the disk has no extended attributes. It names the file too, whose
/// path can say anything.
#[cfg(target_os = "macos")]
fn is_xattr_unsupported(stderr: &str, path: &Path) -> bool {
    stderr
        .replace(path.to_string_lossy().as_ref(), "")
        .to_ascii_lowercase()
        .contains("not supported")
}

/// Other systems have no such mark to miss.
#[cfg(not(target_os = "macos"))]
fn mark_quarantined(_path: &Path) -> io::Result<bool> {
    Ok(true)
}

/// Gives a page the files it asked for. With none, its question is taken back.
pub(super) fn give(
    login: &Login,
    (thread_id, tab_id): (&str, &str),
    request: &str,
    paths: &[PathBuf],
) -> Result<(), String> {
    let boundary = format!("r3-{}", uuid::Uuid::new_v4().simple());
    let reader = MultipartReader::new(paths, &boundary)?;
    let content_length = reader.content_length().to_string();
    let query = [("threadId", thread_id), ("tabId", tab_id), ("chooser", request)];
    let url = login.media_url("upload", &query).map_err(why)?;
    // Large files take a while to arrive in the page.
    build_http_agent(8, 120)
        .post(url.as_str())
        .set("content-type", &format!("multipart/form-data; boundary={boundary}"))
        .set("content-length", &content_length)
        .send(reader)
        .map_err(|e| redact_sensitive_text(&classify_http_error(e).message()))?;
    Ok(())
}

/// Saves what a page downloaded, and says whether it is marked as a download for the system to
/// check. The file only gets its name once it is whole.
pub(super) fn save(
    login: &Login,
    (thread_id, tab_id): (&str, &str),
    download: &str,
    to: &Path,
) -> Result<bool, String> {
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
        // Before it gets its name: under that name, nobody can open it without the mark.
        let is_quarantined = mark_quarantined(&part)?;
        fs::rename(&part, to)?;
        created_part = false;
        Ok(is_quarantined)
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

    /// The mark has to be on the file before it is renamed, and to come along.
    #[cfg(target_os = "macos")]
    #[test]
    fn quarantine_survives_the_rename() {
        let dir = std::env::temp_dir().join(format!("r3-quarantine-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let (part, to) = (dir.join("-w.part"), dir.join("-d.txt"));
        fs::write(&part, "hello").unwrap();
        assert!(mark_quarantined(&part).unwrap());
        fs::rename(&part, &to).unwrap();
        let read = std::process::Command::new("/usr/bin/xattr")
            .args(["-p", "com.apple.quarantine", "--"])
            .arg(&to)
            .output()
            .unwrap();
        let value = String::from_utf8_lossy(&read.stdout).into_owned();
        assert!(value.starts_with("0081;") && value.trim_end().ends_with(";r3;"), "{value:?}");
        // Unexpected quarantine failures must surface as errors instead of publishing unmarked files.
        assert!(mark_quarantined(&dir.join("gone")).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn only_a_disk_without_attributes_lets_a_file_go_unmarked() {
        let path = Path::new("/Volumes/USB/file not supported.txt");
        assert!(is_xattr_unsupported(
            "xattr: [Errno 45] Operation not supported: '/Volumes/USB/file not supported.txt'",
            path
        ));
        assert!(!is_xattr_unsupported(
            "xattr: [Errno 13] Permission denied: '/Volumes/USB/file not supported.txt'",
            path
        ));
    }
}
