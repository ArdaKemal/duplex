//! Where a pack's files are read from. Files are read by name when the room asks for them,
//! so whatever else is in a zip or a folder is never opened.

use anyhow::{Context, Result, bail, ensure};
use std::{
    borrow::Cow,
    io::{Cursor, Read},
    path::Path,
};

/// What a packed room's file name ends in.
pub const EXTENSION: &str = "duplexroom";
/// The largest packed room.
pub const MAX_PACK_BYTES: usize = 4 * 1024 * 1024;
/// The largest file in a room once unpacked.
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;

/// Files built into the program, by name.
pub(crate) type Embedded = &'static [(&'static str, &'static [u8])];

pub(crate) enum Source<'a> {
    Folder(&'a Path),
    Pack(Box<zip::ZipArchive<Cursor<&'a [u8]>>>),
    Embedded(Embedded),
}

impl<'a> Source<'a> {
    pub fn pack(bytes: &'a [u8]) -> Result<Self> {
        ensure!(bytes.len() <= MAX_PACK_BYTES, "the room file is too big");
        let zip = zip::ZipArchive::new(Cursor::new(bytes)).context("not a room file")?;
        Ok(Self::Pack(Box::new(zip)))
    }

    pub fn read(&mut self, name: &str) -> Result<Cow<'static, [u8]>> {
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
        ensure!(
            !name.is_empty()
                && !name.starts_with('.')
                && name.len() <= 64
                && name.chars().all(plain),
            "{name:?}: file names are letters, digits, '-', '_' and '.', without folders"
        );
        match self {
            Self::Folder(folder) => {
                let file = std::fs::File::open(folder.join(name))
                    .with_context(|| format!("cannot open {name}"))?;
                bounded(file, name).map(Cow::Owned)
            }
            Self::Pack(zip) => {
                let file = zip.by_name(name).with_context(|| {
                    format!("cannot find {name}; it belongs at the top of the zip, not in a folder")
                })?;
                bounded(file, name).map(Cow::Owned)
            }
            Self::Embedded(files) => match files.iter().find(|(n, _)| *n == name) {
                Some((_, bytes)) => Ok(Cow::Borrowed(*bytes)),
                None => bail!("{name} is not built in"),
            },
        }
    }
}

/// Reads a file without trusting the size it claims.
fn bounded(file: impl Read, name: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("cannot read {name}"))?;
    ensure!(bytes.len() as u64 <= MAX_FILE_BYTES, "{name} is too big");
    Ok(bytes)
}
