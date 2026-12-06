//! Local version probes and an explicit, read-only yt-dlp stable release check.
use serde::Deserialize;
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{io::AsyncReadExt, process::Command, time::timeout};
#[derive(Clone, Copy, Debug)]
pub enum Tool {
    YtDlp,
    Ffmpeg,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Installed {
    Missing,
    Version(String),
    InvalidPath,
    TimedOut,
    ProbeFailed,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Update {
    Available(String),
    Current(String),
    Ahead(String),
    NotInstalled(String),
    UnknownInstalled(String),
    Unavailable,
}
const PROBE: Duration = Duration::from_secs(3);
const LIMIT: u64 = 32768;
/// Trusted, app-configured absolute executable only. Not a bridge or URL parameter.
pub async fn installed(tool: Tool, path: &Path) -> Installed {
    if !path.is_absolute() {
        return Installed::InvalidPath;
    }
    let path = match path.canonicalize() {
        Ok(p) if p.is_file() => p,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Installed::Missing,
        _ => return Installed::InvalidPath,
    };
    #[cfg(windows)]
    if !path
        .extension()
        .is_some_and(|x| x.eq_ignore_ascii_case("exe"))
    {
        return Installed::InvalidPath;
    }
    let mut cmd = Command::new(path);
    match tool {
        Tool::YtDlp => cmd.args(["--ignore-config", "--version"]),
        Tool::Ffmpeg => cmd.arg("-version"),
    };
    #[cfg(windows)]
    cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    // Tools are trusted installed binaries, not arbitrary scripts. Discard stderr;
    // never relay diagnostics (paths, config or credentials) to the UI.
    let mut child = match cmd
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(c) => c,
        Err(_) => return Installed::ProbeFailed,
    };
    let mut stdout = child.stdout.take().unwrap().take(LIMIT + 1);
    let mut bytes = Vec::new();
    let result = timeout(PROBE, async {
        stdout.read_to_end(&mut bytes).await?;
        if bytes.len() > LIMIT as usize {
            return Ok(false);
        }
        Ok::<_, std::io::Error>(child.wait().await?.success())
    })
    .await;
    if !matches!(result, Ok(Ok(true))) {
        let _ = child.kill().await;
        let _ = child.wait().await;
        return if result.is_err() {
            Installed::TimedOut
        } else {
            Installed::ProbeFailed
        };
    }
    let text = std::str::from_utf8(&bytes).unwrap_or("");
    let version = match tool {
        Tool::YtDlp => text
            .lines()
            .next()
            .map(str::trim)
            .filter(|s| date(s).is_some()),
        Tool::Ffmpeg => text
            .lines()
            .next()
            .and_then(|s| s.strip_prefix("ffmpeg version "))
            .and_then(|s| s.split_ascii_whitespace().next())
            .filter(|s| {
                s.len() <= 96
                    && s.bytes().any(|b| b.is_ascii_digit())
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".-+_:~".contains(&b))
            }),
    };
    version
        .map(|s| Installed::Version(s.into()))
        .unwrap_or(Installed::ProbeFailed)
}
fn date(s: &str) -> Option<[u32; 4]> {
    let vals = s.split('.').collect::<Vec<_>>();
    if !(3..=4).contains(&vals.len())
        || vals[0].len() != 4
        || vals[1].len() != 2
        || vals[2].len() != 2
    {
        return None;
    }
    let mut out = [0; 4];
    for (i, v) in vals.iter().enumerate() {
        if v.len() > 9 || !v.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        out[i] = v.parse().ok()?;
    }
    if out[0] < 2000 || !(1..=12).contains(&out[1]) || !(1..=31).contains(&out[2]) {
        return None;
    }
    Some(out)
}
fn compare(local: &Installed, tag: String) -> Update {
    let Some(v) = date(&tag) else {
        return Update::Unavailable;
    };
    match local {
        Installed::Missing => Update::NotInstalled(tag),
        Installed::Version(s) => match date(s).map(|n| n.cmp(&v)) {
            Some(std::cmp::Ordering::Less) => Update::Available(tag),
            Some(std::cmp::Ordering::Equal) => Update::Current(tag),
            Some(std::cmp::Ordering::Greater) => Update::Ahead(tag),
            None => Update::UnknownInstalled(tag),
        },
        _ => Update::UnknownInstalled(tag),
    }
}
const RELEASE: &str = "https://api.github.com/repos/yt-dlp/yt-dlp/releases/latest";
/// Explicit “Check for update” action only. No install, redirect, executable URL or token.
pub async fn check_yt_dlp(local: &Installed) -> Update {
    query(RELEASE, local).await.unwrap_or(Update::Unavailable)
}
async fn query(endpoint: &str, local: &Installed) -> Option<Update> {
    const MAX: usize = 512 * 1024;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .connect_timeout(Duration::from_secs(2))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("duckTracker-version-check")
        .build()
        .ok()?;
    let mut response = client
        .get(endpoint)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .ok()?;
    if !response.status().is_success() || response.content_length().is_some_and(|n| n > MAX as u64)
    {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > MAX - bytes.len() {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    #[derive(Deserialize)]
    struct Release {
        tag_name: String,
        draft: bool,
        prerelease: bool,
    }
    let release: Release = serde_json::from_slice(&bytes).ok()?;
    if release.draft || release.prerelease {
        return None;
    }
    Some(compare(local, release.tag_name))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn release_fixture() {
        use tokio::{io::AsyncWriteExt, net::TcpListener};
        let local = Installed::Version("2025.01.01".into());
        for (status, body, want) in [
            (
                "200 OK",
                r#"{"tag_name":"2025.01.01","draft":false,"prerelease":false}"#,
                Some(Update::Current("2025.01.01".into())),
            ),
            (
                "200 OK",
                r#"{"tag_name":"2026.01.01","draft":false,"prerelease":false}"#,
                Some(Update::Available("2026.01.01".into())),
            ),
            ("503 Unavailable", "", None),
            ("200 OK", "broken", None),
            ("302 Found", "", None),
        ] {
            let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/release", l.local_addr().unwrap());
            let server = tokio::spawn(async move {
                let (mut s, _) = l.accept().await.unwrap();
                let mut req = [0; 2048];
                let n = s.read(&mut req).await.unwrap();
                assert!(req[..n].starts_with(b"GET /release HTTP/1.1"));
                s.write_all(format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap()
            });
            assert_eq!(query(&url, &local).await, want);
            server.await.unwrap();
        }
    }
    #[test]
    fn unavailable_does_not_mean_current() {
        let tag = "2025.11.20".to_owned();
        assert_eq!(
            compare(&Installed::Missing, tag.clone()),
            Update::NotInstalled(tag.clone())
        );
        assert_eq!(
            compare(&Installed::TimedOut, tag.clone()),
            Update::UnknownInstalled(tag.clone())
        );
        assert_eq!(
            compare(&Installed::Version("2025.11.20.1".into()), tag.clone()),
            Update::Ahead(tag)
        );
        assert_eq!(
            compare(&Installed::Missing, "private data".into()),
            Update::Unavailable
        );
    }
    #[tokio::test]
    async fn missing_and_relative() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(
            installed(Tool::Ffmpeg, &d.path().join("missing")).await,
            Installed::Missing
        );
        assert_eq!(
            installed(Tool::YtDlp, Path::new("yt-dlp")).await,
            Installed::InvalidPath
        );
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn actual_subprocess() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("tool with spaces");
        for (script, expected) in [
            (
                "[ \"$#\" = 2 ] && [ \"$1\" = --ignore-config ] && [ \"$2\" = --version ] || exit 1; printf '2025.10.01\\n'",
                Installed::Version("2025.10.01".into()),
            ),
            ("exec /bin/sleep 30", Installed::TimedOut),
            ("printf 'private path or URL'", Installed::ProbeFailed),
            ("exit 42", Installed::ProbeFailed),
            ("exec /usr/bin/yes 2025.10.01", Installed::ProbeFailed),
        ] {
            std::fs::write(&p, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700)).unwrap();
            assert_eq!(installed(Tool::YtDlp, &p).await, expected);
        }
    }
}
