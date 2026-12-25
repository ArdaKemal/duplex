//! Shares the main screen with itself and prints how well that goes, never what it shows:
//! `cargo run --release -p duplex-screen --example loopback -- [height] [fps] [seconds]`.

use anyhow::{Context, Result};
use duplex_screen::{
    FrameRate, Quality, Resolution, ShareEvent, Sharer, SourceKind, ViewEvent, Viewer, sources,
};
use std::{
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

fn main() -> Result<()> {
    let args: Vec<u32> = std::env::args().skip(1).map_while(|a| a.parse().ok()).collect();
    let arg = |i: usize, or| args.get(i).copied().unwrap_or(or);
    let quality = Quality {
        resolution: Resolution::from_height(arg(0, 1080)).context("no such height")?,
        frame_rate: FrameRate::from_fps(arg(1, 30)).context("no such frame rate")?,
    };
    let source = sources()?
        .into_iter()
        .find(|s| s.kind == SourceKind::Screen)
        .context("no screen")?;
    let (width, height) = (source.width, source.height);

    let (pictures, shown) = mpsc::channel();
    let viewer = Arc::new(Viewer::start(Arc::new(move |event| {
        if event == ViewEvent::Picture {
            let _ = pictures.send(Instant::now());
        }
    }))?);
    let sent = Arc::new(Mutex::new((0usize, 0usize, 0usize)));
    let (view, count) = (viewer.clone(), sent.clone());
    let started = Instant::now();
    let sharer = Sharer::start(
        Some(source.id),
        quality,
        Arc::new(move |event| match event {
            ShareEvent::Frame(frame) => {
                let mut sent = count.lock().unwrap();
                sent.0 += 1;
                sent.1 += frame.data.len();
                sent.2 += usize::from(frame.keyframe);
                view.push(frame);
            }
            ShareEvent::Ended(why) => eprintln!("ended: {why:?}"),
        }),
    )?;

    let time = Duration::from_secs(arg(2, 5).into());
    let (mut got, mut first, mut last, mut gaps, mut size) = (0, None, None, Vec::new(), (0, 0));
    while let Some(left) = time.checked_sub(started.elapsed()) {
        let Ok(at) = shown.recv_timeout(left) else {
            break;
        };
        if let Some(picture) = viewer.take_picture() {
            size = (picture.width, picture.height);
            got += 1;
            first.get_or_insert(at - started);
            if let Some(before) = last.replace(at) {
                gaps.push((at - before).as_secs_f32() * 1000.);
            }
        }
    }
    let elapsed = started.elapsed().as_secs_f32();
    drop(sharer);
    let (frames, bytes, keys) = *sent.lock().unwrap();
    gaps.sort_by(f32::total_cmp);
    let at = |share: f32| gaps.get((gaps.len() as f32 * share) as usize).copied().unwrap_or(0.);
    println!(
        "{width}x{height} -> {}x{} at {} fps: {frames} sent ({keys} key), {got} shown, \
         first after {:.0} ms, gaps {:.0} / {:.0} ms (median / 95%), {:.2} Mbit/s",
        size.0,
        size.1,
        quality.frame_rate.fps(),
        first.map_or(0., |t: Duration| t.as_secs_f32() * 1000.),
        at(0.5),
        at(0.95),
        bytes as f32 * 8. / elapsed / 1e6,
    );
    Ok(())
}
