//! A running capture of one screen or window.

use super::list::Target;
use crate::{Event, Frame, OnEvent, Options, latest::Latest};
use anyhow::{Context, Result, ensure};
use std::{sync::Arc, time::Duration};
use windows::{
    Foundation::{TimeSpan, TypedEventHandler},
    Graphics::{
        Capture::{
            Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem,
            GraphicsCaptureSession,
        },
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        SizeInt32,
    },
    Win32::{
        Foundation::HMODULE,
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP},
            Direct3D11::{
                D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
                D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
                D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
                ID3D11Texture2D,
            },
            Dxgi::{
                Common::{DXGI_FORMAT, DXGI_SAMPLE_DESC},
                IDXGIDevice,
            },
        },
        System::WinRT::{
            Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
            Graphics::Capture::IGraphicsCaptureItemInterop,
        },
    },
    core::{Interface, Ref, factory},
};

const FORMAT: DirectXPixelFormat = DirectXPixelFormat::B8G8R8A8UIntNormalized;
/// One being read, one waiting to be, and one for the system to draw into.
const BUFFERS: i32 = 3;

/// A picture that goes back to the system as soon as it is dropped.
pub struct Picture(Direct3D11CaptureFrame);

impl Drop for Picture {
    fn drop(&mut self) {
        let _ = self.0.Close();
    }
}

/// The part that delivers pictures of up to a certain size.
struct Stream {
    pool: Direct3D11CaptureFramePool,
    arrived: i64,
    session: GraphicsCaptureSession,
    size: SizeInt32,
}

impl Stream {
    fn start(
        device: &IDirect3DDevice,
        item: &GraphicsCaptureItem,
        size: SizeInt32,
        options: Options,
        latest: &Arc<Latest<Picture>>,
    ) -> Result<Self> {
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(device, FORMAT, BUFFERS, size)?;
        let session = pool.CreateCaptureSession(item)?;
        session.SetIsCursorCaptureEnabled(options.cursor)?;
        // Newer versions of Windows only; without them the border shows, or some frames
        // come only to be skipped.
        let _ = session.SetIsBorderRequired(false);
        let _ = session.SetIncludeSecondaryWindows(true);
        let beat = Duration::from_secs(1) / options.fps;
        let _ = session.SetMinUpdateInterval(TimeSpan::from(beat / 2));

        let to = latest.clone();
        let arrived = pool.FrameArrived(&TypedEventHandler::new(
            move |pool: Ref<Direct3D11CaptureFramePool>, _| {
                if let Some(pool) = pool.as_ref()
                    && let Ok(frame) = pool.TryGetNextFrame()
                {
                    to.put(Picture(frame));
                }
                Ok(())
            },
        ))?;
        let this = Self {
            pool,
            arrived,
            session,
            size,
        };
        this.session.StartCapture()?;
        Ok(this)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // The handler holds what the pictures go into, and those hold on to the pool.
        let _ = self.pool.RemoveFrameArrived(self.arrived);
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

pub struct Session {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    system_device: IDirect3DDevice,
    item: GraphicsCaptureItem,
    options: Options,
    latest: Arc<Latest<Picture>>,
    stream: Stream,
    /// The memory pictures are read back into, and its size.
    memory: Option<(ID3D11Texture2D, u32, u32)>,
}

impl Session {
    pub fn open(target: Target, options: Options, latest: &Arc<Latest<Picture>>) -> Result<Self> {
        ensure!(
            GraphicsCaptureSession::IsSupported().unwrap_or(false),
            "this version of Windows cannot share screens"
        );
        let (device, context) = device()?;
        let dxgi: IDXGIDevice = device.cast()?;
        // SAFETY: only needs a live device.
        let system_device: IDirect3DDevice =
            unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }?.cast()?;
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        // SAFETY: both fail for a screen or a window that is gone.
        let item: GraphicsCaptureItem = unsafe {
            match target {
                Target::Screen(monitor) => interop.CreateForMonitor(monitor),
                Target::Window(window) => interop.CreateForWindow(window),
            }
        }
        .context("this cannot be shared")?;
        // Room to grow for a window: a larger pool sends no picture until the window draws
        // again, which a still one may never do.
        let size = larger(item.Size()?, target.most());
        let stream = Stream::start(&system_device, &item, size, options, latest)?;
        Ok(Self {
            device,
            context,
            system_device,
            item,
            options,
            latest: latest.clone(),
            stream,
            memory: None,
        })
    }

    /// Reads a picture back and shows it. Returns whether there was anything to show.
    pub fn show(&mut self, picture: Picture, on_event: &mut OnEvent) -> Result<bool> {
        let content = picture.0.ContentSize()?;
        if content.Width <= 0 || content.Height <= 0 {
            return Ok(false);
        }
        let size = larger(self.stream.size, content);
        if size != self.stream.size {
            // This picture is cut off. A new stream starts with the whole one.
            drop(picture);
            self.stream = Stream::start(
                &self.system_device,
                &self.item,
                size,
                self.options,
                &self.latest,
            )?;
            return Ok(false);
        }
        let copied = self.copy(&picture, content.Width as u32, content.Height as u32)?;
        // Back to the system before the slow part.
        drop(picture);
        if !copied {
            return Ok(false);
        }

        let Some((memory, width, height)) = &self.memory else {
            return Ok(false);
        };
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: a staging texture that may be read, and only this thread uses the context.
        unsafe {
            self.context
                .Map(memory, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
        }?;
        let stride = mapped.RowPitch as usize;
        let len = stride * (*height as usize - 1) + *width as usize * 4;
        // SAFETY: the texture is mapped until `Unmap` below, with `height` rows that are
        // `RowPitch` apart and hold `width` pixels of four bytes each.
        let pixels = unsafe { std::slice::from_raw_parts(mapped.pData.cast::<u8>(), len) };
        let frame = Frame::new(*width, *height, stride, pixels);
        let shown = frame.map(|frame| on_event(Event::Frame(frame)));
        // SAFETY: mapped above, and `pixels` is not used anymore.
        unsafe { self.context.Unmap(memory, 0) };
        shown.map(|()| true)
    }

    /// Starts copying the top left part of a picture into readable memory of that size.
    /// Returns false for a late picture of an earlier stream that was too small for it.
    fn copy(&mut self, picture: &Picture, width: u32, height: u32) -> Result<bool> {
        let access: IDirect3DDxgiInterfaceAccess = picture.0.Surface()?.cast()?;
        // SAFETY: surfaces of a capture are textures; anything else is an error.
        let texture: ID3D11Texture2D = unsafe { access.GetInterface() }?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: only writes `desc`.
        unsafe { texture.GetDesc(&mut desc) };
        if width > desc.Width || height > desc.Height {
            return Ok(false);
        }
        let memory = match self.memory.take() {
            Some(memory) if (memory.1, memory.2) == (width, height) => memory,
            _ => (self.readable(desc.Format, width, height)?, width, height),
        };
        let part = D3D11_BOX {
            left: 0,
            top: 0,
            front: 0,
            right: width,
            bottom: height,
            back: 1,
        };
        // SAFETY: both are textures of this device with the same format, and the part
        // lies within both, as checked above.
        unsafe {
            self.context
                .CopySubresourceRegion(&memory.0, 0, 0, 0, 0, &texture, 0, Some(&part));
        }
        self.memory = Some(memory);
        Ok(true)
    }

    fn readable(&self, format: DXGI_FORMAT, width: u32, height: u32) -> Result<ID3D11Texture2D> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut texture = None;
        // SAFETY: a complete description, and a place for the result.
        unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut texture)) }?;
        texture.context("no memory for the picture")
    }
}

/// Fits both.
fn larger(a: SizeInt32, b: SizeInt32) -> SizeInt32 {
    SizeInt32 {
        Width: a.Width.max(b.Width),
        Height: a.Height.max(b.Height),
    }
}

/// The main graphics card, or the processor where there is none.
fn device() -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let mut error = None;
    for driver in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
        let (mut device, mut context) = (None, None);
        // SAFETY: no adapter or module goes with these driver types, and both results have a
        // place.
        let created = unsafe {
            D3D11CreateDevice(
                None,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        };
        match (created, device, context) {
            (Ok(()), Some(device), Some(context)) => return Ok((device, context)),
            (created, ..) => error = created.err(),
        }
    }
    Err(error.map_or_else(|| anyhow::anyhow!("no device"), Into::into))
        .context("no graphics device to capture with")
}
