use super::*;
use anyhow::bail;

pub fn picks() -> bool {
    false
}

pub fn sources() -> Result<Vec<Source>> {
    Ok(Vec::new())
}

pub fn start(_: Option<&SourceId>, _: Options, _: OnEvent) -> Result<Worker> {
    bail!("this system has no screen capture")
}
