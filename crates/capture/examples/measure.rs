//! Lists what can be captured, then captures the main screen (or the source whose id is
//! given) for a few seconds and prints sizes and timings. Never keeps what it sees.
//!
//! `cargo run --release -p duplex-capture --example measure -- [fps] [source id]`

use anyhow::Result;
use duplex_capture::{Capture, Event, Options, SourceId, SourceKind, sources, system_picks};
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

const TIME: Duration = Duration::from_secs(5);

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let fps = args.next().map_or(Ok(60), |a| a.parse())?;
    let source = args.next().map(SourceId);
    if system_picks() {
        println!("the system asks what to share");
    }
    let listing = Instant::now();
    let found = sources()?;
    let took = listing.elapsed();
    for s in &found {
        // Titles can be private.
        let what = match s.kind {
            SourceKind::Screen => &s.name,
            SourceKind::Window => "a window",
        };
        println!("{:<24} {}x{}  {what}", s.id.0, s.width, s.height);
    }
    println!("listed {} in {took:.1?}", found.len());

    let (tell, told) = mpsc::channel();
    let started = Instant::now();
    let mut sum = 0u64;
    let options = Options { fps, cursor: true };
    let capture = Capture::start(
        source.as_ref(),
        options,
        Box::new(move |event| {
            let at = Instant::now();
            let _ = tell.send(match event {
                Event::Frame(frame) => {
                    // Reads every pixel once, as an encoder would.
                    for row in frame.rows() {
                        sum = row.as_chunks().0.iter().fold(sum, |sum, &bytes| {
                            sum.wrapping_add(u64::from_ne_bytes(bytes))
                        });
                    }
                    std::hint::black_box(sum);
                    Some((at, at.elapsed(), frame.width, frame.height, frame.stride))
                }
                Event::Ended => None,
            });
        }),
    )?;
    println!("started in {:.1?}", started.elapsed());

    let mut frames = Vec::new();
    while let Some(left) = TIME.checked_sub(started.elapsed()) {
        match told.recv_timeout(left) {
            Ok(Some(frame)) => frames.push(frame),
            Ok(None) => {
                println!("the source ended");
                break;
            }
            Err(_) => break,
        }
    }
    let stopping = Instant::now();
    drop(capture);
    println!("stopped in {:.1?}", stopping.elapsed());

    let (Some(first), Some(last)) = (frames.first(), frames.last()) else {
        println!("no frames");
        return Ok(());
    };
    println!("first frame after {:.1?}", first.0 - started);
    let mut sizes: Vec<_> = frames.iter().map(|f| (f.2, f.3, f.4)).collect();
    sizes.dedup();
    println!("width, height, stride: {sizes:?}");
    let span = (last.0 - first.0).as_secs_f64();
    println!(
        "{} frames, {:.1} fps",
        frames.len(),
        (frames.len() - 1) as f64 / span.max(1e-9)
    );
    let mut gaps: Vec<Duration> = frames.windows(2).map(|w| w[1].0 - w[0].0).collect();
    gaps.sort();
    if let (Some(middle), Some(most)) = (gaps.get(gaps.len() / 2), gaps.last()) {
        println!("between frames: {middle:.1?} typical, {most:.1?} at most");
    }
    let mut reads: Vec<Duration> = frames.iter().map(|f| f.1).collect();
    reads.sort();
    println!("reading a frame: {:.2?}", reads[reads.len() / 2]);
    Ok(())
}
