use super::Trashed;
use std::{fs, io, path::Path};

pub fn trash(_: &Path) -> anyhow::Result<Option<Trashed>> {
    Ok(None)
}

pub fn restore(place: &Path, dest: &Path) -> io::Result<()> {
    fs::hard_link(place, dest)?;
    fs::remove_file(place)
}
