//! Screen sharing as Wayland has it: the system asks the person what to share and hands us
//! a PipeWire stream of it.

use super::stream;
use crate::{
    OnEvent, Options,
    latest::{Latest, Over},
    worker::{Worker, hand_out},
};
use anyhow::{Context as _, Result, anyhow};
use ashpd::{
    Error,
    desktop::{
        PersistMode, ResponseError,
        screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType},
    },
    zbus::{block_on, export::futures_core::Stream},
};
use std::{
    pin::pin,
    sync::Arc,
    task::{Context, Waker},
};

pub fn start(options: Options, on_event: OnEvent) -> Result<Worker> {
    let latest = Arc::new(Latest::new());
    let stop = latest.clone();
    Worker::spawn(
        move || stop.finish(Over::Stopped),
        move |ready| {
            let portal = block_on(Screencast::new()).map_err(explain)?;
            let session = block_on(portal.create_session(Default::default())).map_err(explain)?;
            let answer = block_on(async {
                let closed = session.receive_closed().await?;
                // A portal refuses modes it does not know.
                let cursor = if options.cursor {
                    CursorMode::Embedded
                } else {
                    CursorMode::Hidden
                };
                let known = portal.available_cursor_modes().await.unwrap_or_default();
                let mut ask = SelectSourcesOptions::default()
                    .set_sources(SourceType::Monitor | SourceType::Window)
                    .set_multiple(false)
                    .set_persist_mode(PersistMode::DoNot);
                if known.contains(cursor) {
                    ask = ask.set_cursor_mode(cursor);
                }
                portal.select_sources(&session, ask).await?.response()?;
                let picked = portal.start(&session, None, Default::default()).await?;
                let node = picked
                    .response()?
                    .streams()
                    .first()
                    .map(|s| s.pipe_wire_node_id());
                let remote = portal
                    .open_pipe_wire_remote(&session, Default::default())
                    .await?;
                Ok((closed, node, remote))
            });
            let shared = answer.map_err(explain).and_then(|(closed, node, remote)| {
                let node = node.context("nothing was picked to share")?;
                let stream = stream::start(remote, node, options.fps, &latest)?;
                Ok((closed, stream))
            });
            let result = shared.map(|(closed, stream)| {
                ready.tell();
                let mut closed = pin!(closed);
                hand_out(
                    &latest,
                    options.fps,
                    on_event,
                    |picture, on_event| stream.show(picture, on_event),
                    // The person can stop it from the panel. Only looks whether that came,
                    // which zbus receives on a thread of its own.
                    || {
                        let mut look = Context::from_waker(Waker::noop());
                        closed.as_mut().poll_next(&mut look).is_pending()
                    },
                );
            });
            // Otherwise the system keeps showing that the screen is shared.
            let _ = block_on(session.close());
            result
        },
    )
}

fn explain(error: Error) -> anyhow::Error {
    match error {
        Error::Response(ResponseError::Cancelled) => anyhow!("nothing was picked to share"),
        Error::PortalNotFound(_) => anyhow!("this desktop has no portal to share the screen with"),
        e => anyhow!(e).context("the desktop cannot share the screen"),
    }
}
