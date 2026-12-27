mod commit;
pub mod diff;
mod ignore;
mod manifest;
mod observe;
mod trash;
mod watcher;
pub use ignore::{DEFAULT_EXCLUSIONS, IgnoreRules};
pub use manifest::{
    ApplyOutcome, DeleteOutcome, RenameOutcome, Scan, ScannedFile, apply_atomic_bytes,
    apply_atomic_from_store, delete_atomic, hash_file, is_within, normalize_rel_path, rename_atomic,
    restore_atomic, safe_join, scan_directory, write_conflict_copy,
};
pub use observe::{Observed, is_present, observe};
#[doc(hidden)]
pub use trash::replace_trash;
pub use trash::{TRASH, Trashed};
pub use watcher::{ProjectWatcher, SuppressedWrites, WatchEvent};

use anyhow::{Result, ensure};
pub use blake3::Hash;
pub fn hash_bytes(data: &[u8]) -> Hash {
    blake3::hash(data)
}

pub fn hash_chunks<'a>(chunks: impl IntoIterator<Item = &'a str>) -> Hash {
    let mut hasher = blake3::Hasher::new();
    for chunk in chunks {
        hasher.update(chunk.as_bytes());
    }
    hasher.finalize()
}
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

#[derive(Clone)]
pub struct Store(PathBuf);

fn digest(file: &mut File) -> Result<Hash> {
    file.rewind()?;
    Ok(blake3::Hasher::new().update_reader(file)?.finalize())
}

pub(crate) fn copy_hashed(mut source: impl Read, dest: &mut File) -> Result<(Hash, u64)> {
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0; 64 * 1024];
    let mut size = 0;
    loop {
        let n = source.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        dest.write_all(&buf[..n])?;
        size += n as u64;
    }
    Ok((hasher.finalize(), size))
}

impl Store {
    pub fn partial_size(&self, hash: Hash) -> u64 {
        self.path(hash)
            .with_extension("part")
            .metadata()
            .map_or(0, |m| m.len())
    }

    pub fn new(path: PathBuf) -> Self {
        Self(path)
    }

    pub fn root(&self) -> &Path {
        &self.0
    }

    pub fn path(&self, hash: Hash) -> PathBuf {
        self.0.join(hash.to_hex().as_str())
    }

    pub fn remove(&self, hash: Hash) -> io::Result<()> {
        match fs::remove_file(self.path(hash)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    pub fn contains(&self, hash: Hash, size: u64) -> bool {
        self.path(hash)
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() == size)
    }

    pub fn import(&self, path: &Path) -> Result<(Hash, u64)> {
        let source = File::open(path)?;
        ensure!(source.metadata()?.is_file(), "Select a regular file");
        self.import_reader(source)
    }

    pub fn import_reader(&self, source: impl Read) -> Result<(Hash, u64)> {
        fs::create_dir_all(&self.0)?;
        let mut tmp = NamedTempFile::new_in(&self.0)?;
        let (hash, size) = copy_hashed(source, tmp.as_file_mut())?;
        tmp.as_file().sync_all()?;
        if let Err(e) = tmp.persist_noclobber(self.path(hash)) {
            if e.error.kind() != io::ErrorKind::AlreadyExists {
                return Err(e.error.into());
            }
            self.verified(hash, size)?;
        }
        Ok((hash, size))
    }

    pub fn open(&self, hash: Hash, size: u64) -> Result<File> {
        let file = File::open(self.path(hash))?;
        ensure!(file.metadata()?.len() == size, "File size changed");
        Ok(file)
    }

    fn verified(&self, hash: Hash, size: u64) -> Result<File> {
        let mut f = self.open(hash, size)?;
        ensure!(digest(&mut f)? == hash, "Corrupt cached file");
        f.rewind()?;
        Ok(f)
    }

    pub fn save(&self, hash: Hash, size: u64, dest: &Path) -> Result<()> {
        let mut tmp = temp_in(
            dest.parent()
                .ok_or_else(|| anyhow::anyhow!("Missing destination directory"))?,
        )?;
        let source = self.open(hash, size)?;
        ensure!(
            copy_hashed(source, tmp.as_file_mut())? == (hash, size),
            "Attachment verification failed"
        );
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(dest)?;
        Ok(())
    }

    pub fn resume(&self, hash: Hash, size: u64) -> Result<Download> {
        fs::create_dir_all(&self.0)?;
        let dest = self.path(hash);
        let part = dest.with_extension("part");
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&part)?;
        file.try_lock()?;
        if file.metadata()?.len() > size {
            file.set_len(0)?;
        }
        let offset = file.seek(SeekFrom::End(0))?;
        Ok(Download {
            file,
            part,
            dest,
            hash,
            size,
            offset,
        })
    }
}

/// Marks a file that is still being written. It may sit in a watched project folder, but
/// [`IgnoreRules`] never treats it as part of the project.
const TEMP_PREFIX: &str = ".duplex-tmp-";

/// Creates a temporary file beside its destination, ready to be renamed into place.
fn temp_in(dir: &Path) -> io::Result<NamedTempFile> {
    tempfile::Builder::new()
        .prefix(TEMP_PREFIX)
        .tempfile_in(dir)
}

pub struct Download {
    file: File,
    part: PathBuf,
    dest: PathBuf,
    hash: Hash,
    size: u64,
    offset: u64,
}
impl Download {
    pub fn offset(&self) -> u64 {
        self.offset
    }
    pub fn append(&mut self, data: &[u8]) -> Result<()> {
        ensure!(
            data.len() as u64 <= self.size - self.offset,
            "Excess file data"
        );
        self.file.write_all(data)?;
        self.offset += data.len() as u64;
        Ok(())
    }
    pub fn finish(mut self) -> Result<()> {
        ensure!(self.offset == self.size, "Incomplete transfer");
        if digest(&mut self.file)? != self.hash {
            self.file.set_len(0)?;
            anyhow::bail!("BLAKE3 verification failed. Retry the download.")
        }
        self.file.sync_all()?;
        fs::hard_link(&self.part, &self.dest)?;
        fs::remove_file(&self.part)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resume_verify_and_save_without_clobber() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::new(dir.path().join("cache"));
        let hash = blake3::hash(b"abc");
        let mut d = store.resume(hash, 3)?;
        d.append(b"a")?;
        drop(d);
        let mut d = store.resume(hash, 3)?;
        assert_eq!(d.offset(), 1);
        d.append(b"xx")?;
        assert!(d.finish().is_err());
        assert!(!store.contains(hash, 3));
        let mut d = store.resume(hash, 3)?;
        assert_eq!(d.offset(), 0);
        d.append(b"abc")?;
        d.finish()?;
        let dest = dir.path().join("copy");
        store.save(hash, 3, &dest)?;
        assert_eq!(fs::read(&dest)?, b"abc");
        fs::write(&dest, b"keep")?;
        assert!(store.save(hash, 3, &dest).is_err());
        assert_eq!(fs::read(&dest)?, b"keep");
        Ok(())
    }
}
