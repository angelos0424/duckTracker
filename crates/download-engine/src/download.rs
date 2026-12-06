//! The sole producer of yt-dlp argv and consumer of its bounded machine output.
use crate::{Artifact, Failure, Settings, Source};
use std::{
    collections::HashSet,
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use tempfile::TempDir;

pub(crate) struct Stage {
    dir: TempDir,
    root: PathBuf,
}
impl Stage {
    pub fn prepare(s: &Settings) -> Result<Self, Failure> {
        fs::create_dir_all(&s.destination).map_err(|_| Failure::Destination)?;
        let root = s
            .destination
            .canonicalize()
            .map_err(|_| Failure::Destination)?;
        let mut builder = tempfile::Builder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o700));
        }
        let dir = builder
            .prefix(".ducktracker-")
            .tempdir_in(&root)
            .map_err(|_| Failure::Destination)?;
        Ok(Self { dir, root })
    }
    #[cfg(windows)]
    pub fn with_cleanup_disabled(mut self) -> Self {
        self.dir.disable_cleanup(true);
        self
    }
    #[cfg(windows)]
    pub fn enable_cleanup(&mut self) {
        self.dir.disable_cleanup(false);
    }
    pub fn command(&self, tool: &Path, src: &Source, s: &Settings) -> Command {
        let mut cmd = Command::new(tool);
        // Use cwd as -P rather than interpolating the selected folder into a template.
        cmd.current_dir(self.dir.path())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .args([
                "--ignore-config",
                "--no-plugin-dirs",
                "--no-cache-dir",
                "--no-overwrites",
                "--no-simulate",
                "--abort-on-error",
                "--quiet",
                "--newline",
                "--progress",
                "--progress-delta",
                "0.25",
                "--color",
                "never",
                "--encoding",
                "utf-8",
                "--windows-filenames",
                "--progress-template",
                "download:DT_PROGRESS\t%(progress._percent_str)s",
                "--print",
                "before_dl:DT_TITLE\t%(title)j",
                "--print",
                "after_move:DT_FINAL\t%(id)j\t%(filepath)j",
                match src {
                    Source::Video(_) => "--no-playlist",
                    Source::Playlist(_) => "--yes-playlist",
                },
                "-f",
                &s.quality.format(),
                "-P",
                ".",
                "-o",
                &s.template,
                "--",
                &src.canonical_url(),
            ]);
        cmd
    }
    pub fn publish(&self, src: &Source, protocol: &Protocol) -> Result<Vec<Artifact>, Failure> {
        if protocol.invalid
            || protocol.finals.is_empty()
            || (matches!(src, Source::Video(_)) && protocol.finals.len() != 1)
        {
            return Err(Failure::Protocol);
        }
        let mut ids = HashSet::new();
        let mut paths = HashSet::new();
        let mut checked = Vec::new();
        for (id, raw) in &protocol.finals {
            if Source::Video(id.clone()).validate().is_err()
                || (matches!(src, Source::Video(_)) && src.id() != id)
                || !ids.insert(id)
            {
                return Err(Failure::Protocol);
            }
            let stage = self.dir.path();
            let name = raw.file_name().ok_or(Failure::UnsafeOutput)?;
            let path = stage.join(name);
            // A direct member only. No parent traversal, subfolders, links or temporary streams.
            #[cfg(not(windows))]
            let direct = stage.join(raw) == path;
            #[cfg(windows)]
            let direct = raw == Path::new(name)
                || raw
                    .parent()
                    .is_some_and(|p| same_windows_directory(p, stage));
            if !direct || path.parent() != Some(stage) || !paths.insert(path.clone()) {
                return Err(Failure::UnsafeOutput);
            }
            let file_name = name.to_str().ok_or(Failure::UnsafeOutput)?;
            #[cfg(windows)]
            if file_name.contains([':', '*', '?', '"', '<', '>', '|'])
                || file_name.ends_with(['.', ' '])
            {
                return Err(Failure::UnsafeOutput);
            }
            let lower = file_name.to_ascii_lowercase();
            let (stem, ext) = lower.rsplit_once('.').ok_or(Failure::UnsafeOutput)?;
            let stream_suffix = stem.rsplit_once('.').map(|(_, s)| s).unwrap_or("");
            if file_name.starts_with('.')
                || file_name.contains(['\\', '/'])
                || file_name.chars().any(char::is_control)
                || matches!(ext, "part" | "temp" | "ytdl" | "frag")
                || stream_suffix == "temp"
                || stream_suffix
                    .strip_prefix('f')
                    .is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
            {
                return Err(Failure::UnsafeOutput);
            }
            if path.canonicalize().map_err(|_| Failure::InvalidFile)? != path
                || fs::symlink_metadata(&path)
                    .map_err(|_| Failure::InvalidFile)?
                    .file_type()
                    .is_symlink()
            {
                return Err(Failure::UnsafeOutput);
            }
            let meta = fs::metadata(&path).map_err(|_| Failure::InvalidFile)?;
            if !meta.is_file() || meta.len() == 0 {
                return Err(Failure::InvalidFile);
            }
            // FlushFileBuffers (File::sync_all on Windows) requires write access.
            let file = fs::OpenOptions::new()
                .read(true)
                .write(cfg!(windows))
                .open(&path)
                .map_err(|_| Failure::InvalidFile)?;
            let dest = self.root.join(name);
            if fs::symlink_metadata(&dest).is_ok() {
                return Err(Failure::Publish);
            }
            checked.push((id.clone(), path, dest, file));
        }
        let mut out = vec![];
        for (video_id, from, path, file) in checked {
            file.sync_all().map_err(|_| Failure::Publish)?;
            fs::hard_link(from, &path).map_err(|_| Failure::Publish)?;
            let bytes = file.metadata().map_err(|_| Failure::InvalidFile)?.len();
            out.push(Artifact {
                video_id,
                path,
                bytes,
            });
        }
        #[cfg(unix)]
        fs::File::open(&self.root)
            .and_then(|f| f.sync_all())
            .map_err(|_| Failure::Publish)?;
        Ok(out)
    }
}
/// Compare the reported parent lexically, without opening a reported drive/share
/// or normalizing traversal. Accept the ordinary spelling of a verbatim stage path.
#[cfg(windows)]
fn same_windows_directory(a: &Path, b: &Path) -> bool {
    use std::path::{Component, Prefix};
    fn prefix(c: Component<'_>) -> Option<Prefix<'_>> {
        let Component::Prefix(p) = c else { return None };
        Some(match p.kind() {
            Prefix::VerbatimDisk(d) => Prefix::Disk(d),
            Prefix::VerbatimUNC(s, d) => Prefix::UNC(s, d),
            p => p,
        })
    }
    if !a.is_absolute() || !b.is_absolute() {
        return false;
    }
    let (mut a, mut b) = (a.components(), b.components());
    a.next().and_then(prefix) == b.next().and_then(prefix) && a.eq(b)
}

#[derive(Default)]
pub(crate) struct Protocol {
    pub title: Option<String>,
    pub progress: Option<u8>,
    finals: Vec<(String, PathBuf)>,
    pub invalid: bool,
}
impl Protocol {
    fn line(&mut self, b: &[u8], stdout: bool) {
        if let Some(rest) = b.strip_prefix(b"DT_PROGRESS\t") {
            if let Ok(s) = std::str::from_utf8(rest)
                && let Some(x) = s
                    .trim()
                    .strip_suffix('%')
                    .and_then(|p| p.trim().parse::<f64>().ok())
                && (0.0..=100.0).contains(&x)
            {
                self.progress = Some(x as u8);
            }
            return;
        }
        if !stdout {
            return;
        }
        if let Some(rest) = b.strip_prefix(b"DT_TITLE\t") {
            if let Ok(title) = serde_json::from_slice::<String>(rest) {
                self.title = Some(
                    title
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(512)
                        .collect(),
                );
            }
        } else if let Some(rest) = b.strip_prefix(b"DT_FINAL\t") {
            let pair = rest.iter().position(|b| *b == b'\t').and_then(|n| {
                Some((
                    serde_json::from_slice::<String>(&rest[..n]).ok()?,
                    PathBuf::from(serde_json::from_slice::<String>(&rest[n + 1..]).ok()?),
                ))
            });
            if let Some(p) = pair
                && self.finals.len() < 500
            {
                self.finals.push(p)
            } else {
                self.invalid = true
            }
        }
    }
}
/// Nonblocking, bounded per tick and per line. Never capture human stdout/stderr.
#[derive(Default)]
pub(crate) struct Lines {
    buf: Vec<u8>,
    skipping: bool,
}
impl Lines {
    pub fn drain(
        &mut self,
        reader: &mut impl Read,
        protocol: &mut Protocol,
        stdout: bool,
    ) -> io::Result<bool> {
        let mut bytes = [0; 8192];
        for _ in 0..16 {
            match reader.read(&mut bytes) {
                Ok(0) => {
                    if !self.buf.is_empty() && !self.skipping {
                        protocol.line(&self.buf, stdout)
                    }
                    self.buf.clear();
                    return Ok(true);
                }
                Ok(n) => {
                    for &b in &bytes[..n] {
                        if b == b'\n' {
                            if !self.skipping {
                                protocol.line(&self.buf, stdout)
                            }
                            self.buf.clear();
                            self.skipping = false;
                        } else if !self.skipping {
                            if self.buf.len() == 16384 {
                                if stdout && self.buf.starts_with(b"DT_FINAL\t") {
                                    protocol.invalid = true
                                }
                                self.skipping = true;
                                self.buf.clear();
                            } else {
                                self.buf.push(b);
                            }
                        }
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(false)
    }
}
