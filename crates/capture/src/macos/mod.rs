//! ScreenCaptureKit. The system hands out buffers in shared memory, so a frame points
//! straight at one and nothing is copied.

mod list;
mod session;

use super::*;
use crate::{
    latest::{Latest, Over},
    worker::hand_out,
};
use list::Target;
pub use list::sources;
use session::Session;
use std::sync::Arc;

pub fn picks() -> bool {
    false
}

pub fn start(source: Option<&SourceId>, options: Options, on_event: OnEvent) -> Result<Worker> {
    let target = Target::parse(source)?;
    let latest = Arc::new(Latest::new());
    let stop = latest.clone();
    Worker::spawn(
        move || stop.finish(Over::Stopped),
        move |ready| {
            let mut session = Session::open(target, options, &latest)?;
            ready.tell();
            hand_out(
                &latest,
                options.fps,
                on_event,
                |picture, on_event| session.show(&picture, on_event),
                || target.alive(),
            );
            Ok(())
        },
    )
}
