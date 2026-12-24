//! Room packs: a room as a folder or a zip of `room.toml` and the PNGs it names. A pack is
//! only data, and it may come from anyone, so reading one is bounded in bytes, pixels and
//! moving parts, and ends in the [`check`] that people can actually use the room.

mod check;
mod load;
mod manifest;
mod picture;
mod source;

pub(crate) use manifest::Beyond;
pub use source::{EXTENSION, MAX_PACK_BYTES};
pub(crate) use source::{Embedded, Source};

use crate::Room;
use anyhow::{Context, Result, ensure};
use std::{io::Write, path::Path};

impl Room {
    /// Reads a packed room, as people share it.
    pub fn from_pack(bytes: &[u8]) -> Result<Self> {
        Ok(load::load(Source::pack(bytes)?)?.0)
    }

    /// Reads a room from the folder someone is making it in.
    pub fn from_folder(folder: &Path) -> Result<Self> {
        Ok(load::load(Source::Folder(folder))?.0)
    }

    pub(crate) fn embedded(files: Embedded) -> Result<Self> {
        Ok(load::load(Source::Embedded(files))?.0)
    }
}

/// Packs a room's folder into one file, leaving out whatever the room does not use. The
/// same room always packs to the same bytes, so it has one hash.
pub fn pack(folder: &Path) -> Result<Vec<u8>> {
    let (_, files) = load::load(Source::Folder(folder))?;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .last_modified_time(zip::DateTime::default())
        .unix_permissions(0o644);
    let mut source = Source::Folder(folder);
    for name in files {
        zip.start_file(name.as_str(), options)?;
        zip.write_all(&source.read(&name)?)
            .with_context(|| name.clone())?;
    }
    let bytes = zip.finish()?.into_inner();
    ensure!(
        bytes.len() <= MAX_PACK_BYTES,
        "the packed room is {} KB, the most is {} KB",
        bytes.len() / 1024,
        MAX_PACK_BYTES / 1024
    );
    Ok(bytes)
}

#[cfg(test)]
mod tests;
