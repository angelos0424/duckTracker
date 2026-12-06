use crate::{Error, Job, Settings};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs::{self, File, OpenOptions},
    io::{BufReader, ErrorKind},
    path::{Path, PathBuf},
};

/// An exclusive lifetime lease, not just a per-write mutex. Implementations must
/// acquire it before load, atomically and durably replace individual records,
/// and retain interrupted/terminal jobs. No callbacks or other scheduler writers.
pub trait Store {
    fn load(&mut self) -> Result<Vec<Job>, Error>;
    /// Map a new source to its existing history/check row if applicable.
    /// The default uses an unused engine-local key; never renumber on reopen.
    fn allocate_row(&mut self, _source: &crate::Source, suggested: u64) -> Result<u64, Error> {
        Ok(suggested)
    }
    /// Indexed stores load only recoverable work at startup. Terminal rows remain
    /// authoritative on disk and are fetched individually for duplicate/retry.
    fn pages_terminals(&self) -> bool {
        false
    }
    fn terminal_by_id(&self, _id: &str) -> Result<Option<Job>, Error> {
        Ok(None)
    }
    fn terminal_by_row(&self, _row: u64) -> Result<Option<Job>, Error> {
        Ok(None)
    }
    fn save(&mut self, job: &Job) -> Result<(), Error>;
    fn load_settings(&mut self) -> Result<Option<Settings>, Error>;
    fn save_settings(&mut self, settings: &Settings) -> Result<(), Error>;
}

/// Standalone store for a dedicated app-private directory, **not** the legacy DB.
pub struct DirectoryStore {
    root: PathBuf,
    _owner: File,
}
impl DirectoryStore {
    pub fn open(root: impl AsRef<Path>) -> Result<Self, Error> {
        let root = root.as_ref();
        let mut dir = fs::DirBuilder::new();
        dir.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            dir.mode(0o700);
        }
        dir.create(root)?;
        if fs::symlink_metadata(root)?.file_type().is_symlink() {
            return Err(Error::InvalidStore);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if root.metadata()?.permissions().mode() & 0o077 != 0 {
                return Err(Error::Settings(
                    "use a dedicated owner-only state directory",
                ));
            }
        }
        let root = root.canonicalize()?;
        let owner = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(root.join("owner.lock"))?;
        match owner.try_lock() {
            Ok(()) => (),
            Err(std::fs::TryLockError::WouldBlock) => return Err(Error::Busy),
            Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
        };
        Ok(Self {
            root,
            _owner: owner,
        })
    }
    fn write(&self, name: &str, value: &impl Serialize) -> Result<(), Error> {
        let tmp = tempfile::NamedTempFile::new_in(&self.root)?;
        serde_json::to_writer(tmp.as_file(), value).map_err(json_error)?;
        tmp.as_file().sync_all()?;
        tmp.persist(self.root.join(name))
            .map_err(|e| Error::from(e.error))?;
        #[cfg(unix)]
        File::open(&self.root)?.sync_all()?;
        Ok(())
    }
}
fn json_error(e: serde_json::Error) -> Error {
    e.io_error_kind()
        .map(Error::Storage)
        .unwrap_or(Error::InvalidStore)
}
fn read<T: DeserializeOwned>(path: &Path) -> Result<T, Error> {
    serde_json::from_reader(BufReader::new(File::open(path)?)).map_err(json_error)
}
impl Store for DirectoryStore {
    fn load(&mut self) -> Result<Vec<Job>, Error> {
        let mut out = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("job-") {
                let j: Job = read(&entry.path())?;
                if name != format!("job-{}.json", j.attempt.row) {
                    return Err(Error::InvalidStore);
                }
                out.push(j);
            }
        }
        Ok(out)
    }
    fn save(&mut self, j: &Job) -> Result<(), Error> {
        self.write(&format!("job-{}.json", j.attempt.row), j)
    }
    fn load_settings(&mut self) -> Result<Option<Settings>, Error> {
        match read(&self.root.join("settings.json")) {
            Ok(s) => Ok(Some(s)),
            Err(Error::Storage(ErrorKind::NotFound)) => Ok(None),
            Err(e) => Err(e),
        }
    }
    fn save_settings(&mut self, s: &Settings) -> Result<(), Error> {
        self.write("settings.json", s)
    }
}
