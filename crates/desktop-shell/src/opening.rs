//! User gestures only. Never pass history strings or extension requests to a shell.
use anyhow::{Result, anyhow, bail, ensure};
use std::path::{Path, PathBuf};
use url::Url;

fn content_url(raw: &str) -> Result<Url> {
    ensure!(
        raw.len() <= 2048
            && !raw
                .chars()
                .any(|c| c.is_control() || c.is_whitespace() || c == '\\'),
        "unsupported source URL"
    );
    let u = Url::parse(raw).map_err(|_| anyhow!("unsupported source URL"))?;
    ensure!(
        matches!(u.scheme(), "https" | "http")
            && u.username().is_empty()
            && u.password().is_none()
            && u.port().is_none(),
        "unsupported source URL"
    );
    let parameter = |key| {
        let mut vs = u.query_pairs().filter(|(k, _)| k == key);
        let first = vs.next()?.1.into_owned();
        vs.next().is_none().then_some(first)
    };
    let (watch, id) = match (u.host_str(), u.path().trim_end_matches('/')) {
        (Some("youtu.be"), p) => (true, p.strip_prefix('/').map(String::from)),
        (Some("www.youtube.com" | "youtube.com" | "m.youtube.com"), p) => match p {
            "/watch" => (true, parameter("v")),
            "/playlist" => (false, parameter("list")),
            p => (
                true,
                ["/shorts/", "/embed/", "/v/", "/e/"]
                    .iter()
                    .find_map(|prefix| p.strip_prefix(prefix).map(String::from)),
            ),
        },
        _ => bail!("unsupported source URL"),
    };
    let id = id
        .filter(|id| {
            (if watch {
                id.len() == 11
            } else {
                (1..=128).contains(&id.len())
            }) && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        })
        .ok_or_else(|| anyhow!("invalid content ID"))?;
    Ok(Url::parse(&format!(
        "https://www.youtube.com/{}{id}",
        if watch { "watch?v=" } else { "playlist?list=" }
    ))?)
}
/// Only reconstruct known YouTube video/playlist URLs. Drop tracking and credentials.
pub async fn open_source(raw: &str) -> Result<()> {
    let url = content_url(raw)?;
    #[cfg(target_os = "linux")]
    {
        ashpd::desktop::open_uri::OpenFileRequest::default()
            .send_uri(&url)
            .await?
            .response()?;
        Ok(())
    }
    #[cfg(any(target_os = "macos", windows))]
    {
        tokio::task::spawn_blocking(move || open::that_detached(url.as_str())).await??;
        Ok(())
    }
}
fn local(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        let disk = matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)|Prefix::VerbatimDisk(_)));
        disk && path.is_absolute()
            && !path
                .components()
                .any(|c| matches!(c,Component::Normal(n) if n.to_string_lossy().contains(':')))
    }
    #[cfg(not(windows))]
    {
        path.is_absolute()
    }
}
fn media(root: &Path, path: &Path) -> Result<(PathBuf, PathBuf)> {
    ensure!(local(root) && local(path), "expected absolute local paths");
    let root = root.canonicalize()?;
    let file = path.canonicalize()?;
    ensure!(
        local(&root) && local(&file) && root.is_dir() && file.starts_with(&root) && file.is_file(),
        "not a file in the download directory"
    );
    let ext = file
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    ensure!(
        matches!(
            ext.as_str(),
            "mp4"
                | "webm"
                | "mkv"
                | "m4a"
                | "mp3"
                | "opus"
                | "ogg"
                | "flac"
                | "wav"
                | "mov"
                | "aac"
        ),
        "not a supported media file"
    );
    Ok((root, file))
}
/// Only open an existing media file under the app-configured download root.
pub async fn open_media(root: &Path, path: &Path) -> Result<()> {
    let (_root, file) = media(root, path)?;
    #[cfg(target_os = "linux")]
    {
        use std::os::{
            fd::AsRawFd,
            unix::fs::{OpenOptionsExt, PermissionsExt},
        };
        let fd = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(
                (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
            )
            .open(&file)?;
        let actual = std::fs::read_link(format!("/proc/self/fd/{}", fd.as_raw_fd()))?;
        let meta = fd.metadata()?;
        ensure!(
            actual == file && meta.is_file() && meta.permissions().mode() & 0o111 == 0,
            "unsafe media file"
        );
        ashpd::desktop::open_uri::OpenFileRequest::default()
            .send_file(&fd)
            .await?
            .response()?;
        Ok(())
    }
    #[cfg(any(target_os = "macos", windows))]
    {
        tokio::task::spawn_blocking(move || open::that_detached(file)).await??;
        Ok(())
    }
}
/// A cancellation is not an empty path. The caller decides whether to persist a selection.
pub async fn pick_folder() -> Result<Option<PathBuf>> {
    #[cfg(target_os = "linux")]
    let chosen = {
        use ashpd::desktop::{ResponseError, file_chooser::SelectedFiles};
        let response = SelectedFiles::open_file()
            .title("Select download directory")
            .multiple(false)
            .directory(true)
            .send()
            .await?
            .response();
        match response {
            Ok(files) => {
                let [uri] = files.uris() else {
                    bail!("expected one folder")
                };
                Some(
                    uri.to_file_path()
                        .map_err(|_| anyhow!("not a local folder"))?,
                )
            }
            Err(ashpd::Error::Response(ResponseError::Cancelled)) => None,
            Err(e) => return Err(e.into()),
        }
    };
    #[cfg(any(target_os = "macos", windows))]
    let chosen = rfd::AsyncFileDialog::new()
        .set_title("Select download directory")
        .pick_folder()
        .await
        .map(|h| h.path().to_owned());
    chosen
        .map(|path| {
            ensure!(local(&path) && path.is_dir(), "not a local folder");
            let canonical = path.canonicalize()?;
            ensure!(local(&canonical), "not a local folder");
            Ok(canonical)
        })
        .transpose()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn canonical_sources_only() {
        assert_eq!(
            content_url("https://youtu.be/abcdefghijk?feature=secret")
                .unwrap()
                .as_str(),
            "https://www.youtube.com/watch?v=abcdefghijk"
        );
        for bad in [
            "file:///etc/passwd",
            "https://youtu.be",
            "https://youtu.be/",
            "https://user:pass@youtube.com/watch?v=abcdefghijk",
            "https://youtube.com.evil.test/watch?v=abcdefghijk",
            "https://youtube.com/watch?v=abcdefghijk&v=bbbbbbbbbbb",
            "https://youtube.com/redirect?q=https://example.invalid",
            "https://youtube.com:8888/watch?v=abcdefghijk",
        ] {
            assert!(content_url(bad).is_err(), "{bad}");
        }
    }
    #[test]
    fn restrict_media() {
        let d = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let f = d.path().join("play me.mp4");
        std::fs::write(&f, b"").unwrap();
        assert!(media(d.path(), &f).is_ok());
        let bad = d.path().join("run.cmd");
        std::fs::write(&bad, b"").unwrap();
        assert!(media(d.path(), &bad).is_err());
        assert!(media(outside.path(), &f).is_err());
        assert!(media(d.path(), Path::new("relative.mp4")).is_err());
        #[cfg(unix)]
        {
            let link = outside.path().join("link.mp4");
            std::os::unix::fs::symlink(&f, &link).unwrap();
            assert!(media(outside.path(), &link).is_err());
        }
    }
}
