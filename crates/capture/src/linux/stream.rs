//! Receives a PipeWire video stream on a thread of its own.

use crate::{
    Event, Frame, OnEvent,
    latest::{Latest, Over},
    pixels::{self, Part},
    worker::Worker,
};
use anyhow::{Context, Result};
use pipewire::{
    self as pw,
    context::ContextRc,
    main_loop::MainLoopRc,
    properties::properties,
    spa::{
        self,
        buffer::{ChunkFlags, meta::MetaVideoCrop},
        param::{
            ParamType,
            format::{FormatProperties, MediaSubtype, MediaType},
            video::{VideoFormat, VideoInfoRaw},
        },
        pod::{
            ChoiceValue, Object, Pod, Property, Value, object, property, serialize::PodSerializer,
        },
        utils::{Choice, ChoiceEnum, ChoiceFlags, Direction, Fraction, Id, Rectangle, SpaTypes},
    },
    stream::{Stream as PwStream, StreamBox, StreamFlags, StreamState},
};
use std::{
    os::fd::OwnedFd,
    sync::{Arc, Mutex},
};

/// Larger than any screen.
const LARGEST: u32 = 1 << 16;

/// A copy of what came, because PipeWire wants its buffer back on its own thread.
pub struct Picture {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

/// Memory of pictures that were shown, for the next ones.
type Spare = Arc<Mutex<Vec<Vec<u8>>>>;

pub struct Stream {
    spare: Spare,
    _worker: Worker,
}

impl Stream {
    pub fn show(&self, picture: Picture, on_event: &mut OnEvent) -> Result<bool> {
        let Picture {
            width,
            height,
            pixels,
        } = picture;
        on_event(Event::Frame(Frame::new(
            width,
            height,
            width as usize * 4,
            &pixels,
        )?));
        keep(&self.spare, pixels);
        Ok(true)
    }
}

fn keep(spare: &Spare, pixels: Vec<u8>) {
    let mut spare = spare.lock().unwrap_or_else(|e| e.into_inner());
    // One is being filled, one waits and one is shown.
    if spare.len() < 3 {
        spare.push(pixels);
    }
}

pub fn start(
    remote: OwnedFd,
    node: u32,
    fps: u32,
    latest: &Arc<Latest<Picture>>,
) -> Result<Stream> {
    let spare = Spare::default();
    let receiver = Receiver {
        format: VideoInfoRaw::default(),
        latest: latest.clone(),
        spare: spare.clone(),
    };
    let (stop, stopped) = pw::channel::channel();
    let worker = Worker::spawn(
        move || {
            let _ = stop.send(());
        },
        move |ready| {
            pw::init();
            let main_loop = MainLoopRc::new(None)?;
            let quit = main_loop.clone();
            let _stopped = stopped.attach(main_loop.loop_(), move |()| quit.quit());
            let context = ContextRc::new(&main_loop, None)?;
            let core = context
                .connect_fd_rc(remote, None)
                .context("PipeWire does not answer")?;
            let stream = StreamBox::new(
                &core,
                "Duplex",
                properties! {
                    *pw::keys::MEDIA_TYPE => "Video",
                    *pw::keys::MEDIA_CATEGORY => "Capture",
                    *pw::keys::MEDIA_ROLE => "Screen",
                },
            )?;
            let _listener = stream
                .add_local_listener_with_user_data(receiver)
                .state_changed(|_, receiver, old, new| {
                    let gone = match new {
                        StreamState::Error(_) => true,
                        StreamState::Unconnected => old != StreamState::Unconnected,
                        _ => false,
                    };
                    if gone {
                        receiver.latest.finish(Over::Ended);
                    }
                })
                .param_changed(|stream, receiver, id, param| {
                    if id == ParamType::Format.as_raw()
                        && let Some(param) = param
                        && receiver.format.parse(param).is_ok()
                    {
                        ask_for_buffers(stream);
                    }
                })
                .process(|stream, receiver| receiver.receive(stream))
                .register()?;
            let formats = bytes(formats(fps))?;
            stream.connect(
                Direction::Input,
                Some(node),
                // When what it shows is gone, it should end and not show something else.
                StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS | StreamFlags::DONT_RECONNECT,
                &mut [Pod::from_bytes(&formats).context("no video formats")?],
            )?;
            ready.tell();
            main_loop.run();
            Ok(())
        },
    )?;
    Ok(Stream {
        spare,
        _worker: worker,
    })
}

struct Receiver {
    format: VideoInfoRaw,
    latest: Arc<Latest<Picture>>,
    spare: Spare,
}

impl Receiver {
    fn receive(&mut self, stream: &PwStream) {
        // Only the newest one; the others go straight back.
        let mut newest = None;
        while let Some(buffer) = stream.dequeue_buffer() {
            newest = Some(buffer);
        }
        let Some(mut buffer) = newest else { return };
        let size = self.format.size();
        let whole = Part {
            x: 0,
            y: 0,
            width: size.width as usize,
            height: size.height as usize,
        };
        // A window's picture often comes in a buffer as large as the screen.
        let part = buffer
            .find_meta::<MetaVideoCrop>()
            .map(|crop| crop.meta_region())
            .filter(|region| region.is_valid())
            .map_or(whole, |region| Part {
                x: region.position().x.max(0) as usize,
                y: region.position().y.max(0) as usize,
                width: region.size().width as usize,
                height: region.size().height as usize,
            });
        let Some(data) = buffer.datas_mut().first_mut() else {
            return;
        };
        let chunk = data.chunk();
        // Without a size only something other than the picture changed, such as the pointer.
        if chunk.size() == 0 || chunk.flags().contains(ChunkFlags::CORRUPTED) {
            return;
        }
        let stride = match chunk.stride() {
            0 => whole.width * 4,
            stride => stride.max(0) as usize,
        };
        let offset = chunk.offset() as usize;
        let swap = matches!(self.format.format(), VideoFormat::RGBx | VideoFormat::RGBA);
        let mut spare = self.spare.lock().unwrap_or_else(|e| e.into_inner());
        let mut pixels = spare.pop().unwrap_or_default();
        drop(spare);
        let copied = data
            .data()
            .and_then(|all| all.get(offset..))
            .is_some_and(|all| pixels::copy(all, stride, part, swap, &mut pixels));
        let unused = if copied {
            let picture = Picture {
                width: part.width as u32,
                height: part.height as u32,
                pixels,
            };
            self.latest.put(picture).map(|old| old.pixels)
        } else {
            Some(pixels)
        };
        if let Some(pixels) = unused {
            keep(&self.spare, pixels);
        }
    }
}

/// Pictures in plain memory of any size, at most `fps` a second. No modifiers, so that
/// nobody sends buffers that only the graphics card can read.
fn formats(fps: u32) -> Object {
    object!(
        SpaTypes::ObjectParamFormat,
        ParamType::EnumFormat,
        property!(FormatProperties::MediaType, Id, MediaType::Video),
        property!(FormatProperties::MediaSubtype, Id, MediaSubtype::Raw),
        property!(
            FormatProperties::VideoFormat,
            Choice,
            Enum,
            Id,
            VideoFormat::BGRx,
            VideoFormat::BGRx,
            VideoFormat::BGRA,
            VideoFormat::RGBx,
            VideoFormat::RGBA,
        ),
        property!(
            FormatProperties::VideoSize,
            Choice,
            Range,
            Rectangle,
            Rectangle {
                width: 1920,
                height: 1080
            },
            Rectangle {
                width: 1,
                height: 1
            },
            Rectangle {
                width: LARGEST,
                height: LARGEST
            }
        ),
        // Screens change when they change, which is a rate of 0.
        property!(
            FormatProperties::VideoFramerate,
            Choice,
            Range,
            Fraction,
            Fraction { num: 0, denom: 1 },
            Fraction { num: 0, denom: 1 },
            Fraction { num: fps, denom: 1 }
        ),
        property!(
            FormatProperties::VideoMaxFramerate,
            Choice,
            Range,
            Fraction,
            Fraction { num: fps, denom: 1 },
            Fraction { num: 1, denom: 1 },
            Fraction { num: fps, denom: 1 }
        ),
    )
}

/// Asks for memory we can read, and to be told which part of it is the picture.
fn ask_for_buffers(stream: &PwStream) {
    let readable = 1 << spa::sys::SPA_DATA_MemPtr | 1 << spa::sys::SPA_DATA_MemFd;
    let buffers = Object {
        type_: SpaTypes::ObjectParamBuffers.as_raw(),
        id: ParamType::Buffers.as_raw(),
        properties: vec![Property::new(
            spa::sys::SPA_PARAM_BUFFERS_dataType,
            Value::Choice(ChoiceValue::Int(Choice(
                ChoiceFlags::empty(),
                ChoiceEnum::Flags {
                    default: readable,
                    flags: Vec::new(),
                },
            ))),
        )],
    };
    let crop = Object {
        type_: SpaTypes::ObjectParamMeta.as_raw(),
        id: ParamType::Meta.as_raw(),
        properties: vec![
            Property::new(
                spa::sys::SPA_PARAM_META_type,
                Value::Id(Id(spa::sys::SPA_META_VideoCrop)),
            ),
            Property::new(
                spa::sys::SPA_PARAM_META_size,
                Value::Int(size_of::<MetaVideoCrop>() as i32),
            ),
        ],
    };
    if let (Ok(buffers), Ok(crop)) = (bytes(buffers), bytes(crop))
        && let (Some(buffers), Some(crop)) = (Pod::from_bytes(&buffers), Pod::from_bytes(&crop))
    {
        let _ = stream.update_params(&mut [buffers, crop]);
    }
}

fn bytes(object: Object) -> Result<Vec<u8>> {
    let to = std::io::Cursor::new(Vec::new());
    let (written, _) = PodSerializer::serialize(to, &Value::Object(object))
        .ok()
        .context("not a PipeWire object")?;
    Ok(written.into_inner())
}
