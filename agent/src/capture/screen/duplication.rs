//! Windows desktop duplication (DXGI): the GPU hands over the finished desktop
//! and says when and where it changed. Works on the lock and sign-in screens too,
//! since the capture worker runs as SYSTEM on the desktop that owns input.
//!
//! Uses `DuplicateOutput`, which always delivers 8-bit BGRA (also from HDR
//! desktops) and does not depend on the process's DPI awareness.

use std::time::{Duration, Instant};

use anyhow::Context;
use windows::core::Interface;
use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_BOX,
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_FLAG, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_ROTATION_IDENTITY, DXGI_MODE_ROTATION_UNSPECIFIED,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput, IDXGIOutput1,
    IDXGIOutputDuplication, IDXGIResource, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
    DXGI_OUTDUPL_MOVE_RECT,
};

use super::source::{merge_rows, Picture, PixelOrder, Rows};

/// Pointer movements are reported as fast as the mouse sends them; look for a
/// change of the desktop at most this often while they come in.
const POINTER_PAUSE: Duration = Duration::from_millis(4);
/// With more changed areas than this the whole desktop is copied in one go.
const MAX_AREA_COPIES: usize = 32;
const WHOLE_COPY_EVERY: Duration = Duration::from_secs(5);

pub(super) struct Duplication {
    context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    /// CPU-readable copy of the desktop, brought up to date with every frame.
    staging: ID3D11Texture2D,
    width: u32,
    height: u32,
    /// Where `staging` can be read. Set from one frame until the next is asked for.
    mapped: Option<D3D11_MAPPED_SUBRESOURCE>,
    /// `staging` has held a whole desktop, so changes can be copied into it.
    complete: bool,
    copied_whole_at: Instant,
    /// Rows the last frame changed; `None`: possibly all.
    changed: Option<Vec<Rows>>,
    moved: Vec<DXGI_OUTDUPL_MOVE_RECT>,
    dirty: Vec<RECT>,
}

/// What [`Duplication::acquire`] found.
enum Update {
    Nothing,
    /// Only the pointer moved. The browser draws its own, so there is nothing to send.
    Pointer,
    Desktop,
}

impl Duplication {
    /// Duplicate the monitor with this `HMONITOR` (truncated, as `xcap` reports it).
    pub fn open(monitor_id: u32) -> anyhow::Result<Self> {
        let (adapter, output) = find_output(monitor_id)?;
        // SAFETY: plain COM calls on interfaces owned by this thread; the out
        // pointers are live locals.
        unsafe {
            let desc = output.GetDesc()?;
            // Rotated outputs are delivered unrotated; leave those to the fallback.
            anyhow::ensure!(
                [DXGI_MODE_ROTATION_IDENTITY, DXGI_MODE_ROTATION_UNSPECIFIED]
                    .contains(&desc.Rotation),
                "the display is rotated"
            );
            let (mut device, mut context) = (None::<ID3D11Device>, None);
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_FLAG(0),
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let device = device.context("no Direct3D device")?;
            let context = context.context("no Direct3D context")?;
            let duplication = output.cast::<IDXGIOutput1>()?.DuplicateOutput(&device)?;
            let mode = duplication.GetDesc().ModeDesc;
            let mut staging = None;
            device.CreateTexture2D(
                &D3D11_TEXTURE2D_DESC {
                    Width: mode.Width,
                    Height: mode.Height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_STAGING,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut staging),
            )?;
            Ok(Self {
                copied_whole_at: Instant::now(),
                context,
                duplication,
                staging: staging.context("no staging texture")?,
                width: mode.Width,
                height: mode.Height,
                mapped: None,
                complete: false,
                changed: None,
                moved: Vec::new(),
                dirty: Vec::new(),
            })
        }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Wait up to `wait` for the desktop to change; true when [`Self::picture`]
    /// is new. An error means the duplication ended (desktop or mode switch) and
    /// has to be opened again.
    pub fn wait_for_change(&mut self, wait: Duration) -> anyhow::Result<bool> {
        self.unmap();
        let deadline = Instant::now() + wait;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.acquire(left)? {
                Update::Nothing => return Ok(false),
                Update::Pointer if left.is_zero() => return Ok(false),
                Update::Pointer => std::thread::sleep(POINTER_PAUSE.min(left)),
                Update::Desktop => {
                    self.map()?;
                    return Ok(true);
                }
            }
        }
    }

    /// Take the next update within `wait` and bring `staging` up to date with it.
    fn acquire(&mut self, wait: Duration) -> anyhow::Result<Update> {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<IDXGIResource> = None;
        // SAFETY: the out pointers are live locals, and an acquired frame is
        // released below before anything else touches the duplication.
        unsafe {
            match self.duplication.AcquireNextFrame(
                wait.as_millis() as u32,
                &mut info,
                &mut resource,
            ) {
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(Update::Nothing),
                other => other?,
            }
            // A zero present time means only the pointer changed.
            let update = match &resource {
                Some(resource) if info.LastPresentTime != 0 => {
                    resource.cast::<ID3D11Texture2D>().map(|desktop| {
                        self.copy(&desktop, info.TotalMetadataBufferSize);
                        Update::Desktop
                    })
                }
                _ => Ok(Update::Pointer),
            };
            self.duplication.ReleaseFrame()?;
            Ok(update?)
        }
    }

    /// Copy what the acquired frame changed, or everything when that is unknown.
    fn copy(&mut self, desktop: &ID3D11Texture2D, metadata_bytes: u32) {
        // Some virtual and USB displays leave out changes; a whole copy now and then
        // keeps a missed one from staying on screen.
        let known = self.complete && self.copied_whole_at.elapsed() < WHOLE_COPY_EVERY;
        let areas = if known {
            self.changed_areas(metadata_bytes)
        } else {
            None
        };
        // SAFETY: both textures have the duplicated output's size and format and are
        // not mapped; every box is a live local and lies within them.
        unsafe {
            match &areas {
                Some(areas) if areas.len() <= MAX_AREA_COPIES => {
                    for area in areas {
                        self.context.CopySubresourceRegion(
                            &self.staging,
                            0,
                            area.left,
                            area.top,
                            0,
                            desktop,
                            0,
                            Some(&raw const *area),
                        );
                    }
                }
                _ => self.context.CopyResource(&self.staging, desktop),
            }
        }
        if !known {
            self.copied_whole_at = Instant::now();
        }
        self.complete = true;
        self.changed = areas.map(|areas| {
            let mut rows = areas.iter().map(|a| a.top..a.bottom).collect();
            merge_rows(&mut rows);
            rows
        });
    }

    /// The areas in which the acquired frame differs from the one before, `None`
    /// when Windows does not say.
    fn changed_areas(&mut self, metadata_bytes: u32) -> Option<Vec<D3D11_BOX>> {
        if metadata_bytes == 0 {
            return None;
        }
        // The size covers both kinds of areas together.
        let room = |size: usize| (metadata_bytes as usize).div_ceil(size);
        let (moved, dirty) = (
            room(size_of::<DXGI_OUTDUPL_MOVE_RECT>()),
            room(size_of::<RECT>()),
        );
        self.moved.resize(moved, DXGI_OUTDUPL_MOVE_RECT::default());
        self.dirty.resize(dirty, RECT::default());
        let (mut moved_bytes, mut dirty_bytes) = (0u32, 0u32);
        // SAFETY: the buffers are live and at least `metadata_bytes` long.
        unsafe {
            self.duplication
                .GetFrameMoveRects(metadata_bytes, self.moved.as_mut_ptr(), &mut moved_bytes)
                .ok()?;
            self.duplication
                .GetFrameDirtyRects(metadata_bytes, self.dirty.as_mut_ptr(), &mut dirty_bytes)
                .ok()?;
        }
        let moved = moved_bytes as usize / size_of::<DXGI_OUTDUPL_MOVE_RECT>();
        let dirty = dirty_bytes as usize / size_of::<RECT>();
        // The desktop is delivered whole, so where something moved to is copied like
        // any other change; what it uncovered is reported as changed.
        let targets = self.moved.iter().take(moved).map(|m| m.DestinationRect);
        let rects = targets.chain(self.dirty.iter().take(dirty).copied());
        let (width, height) = (self.width as i32, self.height as i32);
        let areas: Vec<D3D11_BOX> = rects
            .map(|r| D3D11_BOX {
                left: r.left.clamp(0, width) as u32,
                top: r.top.clamp(0, height) as u32,
                front: 0,
                right: r.right.clamp(0, width) as u32,
                bottom: r.bottom.clamp(0, height) as u32,
                back: 1,
            })
            .filter(|area| area.left < area.right && area.top < area.bottom)
            .collect();
        (!areas.is_empty()).then_some(areas)
    }

    /// Make `staging` readable, waiting for the GPU to finish copying.
    fn map(&mut self) -> anyhow::Result<()> {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: the out pointer is a live local and the texture is not mapped yet.
        unsafe {
            self.context
                .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        }
        self.mapped = Some(mapped);
        let stride = mapped.RowPitch;
        anyhow::ensure!(
            stride >= self.width * 4 && stride.is_multiple_of(4) && !mapped.pData.is_null(),
            "unexpected texture layout"
        );
        Ok(())
    }

    fn unmap(&mut self) {
        if self.mapped.take().is_some() {
            // SAFETY: `staging` is mapped, and no picture borrows it any more.
            unsafe { self.context.Unmap(&self.staging, 0) };
        }
    }

    /// The desktop as of the last change, if [`Self::wait_for_change`] just found one.
    pub fn picture(&self) -> Option<Picture<'_>> {
        let mapped = self.mapped?;
        let stride = mapped.RowPitch as usize;
        let bytes = stride * (self.height as usize).checked_sub(1)? + self.width as usize * 4;
        // SAFETY: a mapped texture is `height` rows, `RowPitch` bytes apart, of at
        // least `width` 4-byte pixels (checked in `map`). It stays mapped until
        // `unmap`, which needs this borrow to have ended.
        let pixels = unsafe { std::slice::from_raw_parts(mapped.pData.cast::<u8>(), bytes) };
        Some(Picture {
            pixels,
            stride,
            width: self.width,
            height: self.height,
            order: PixelOrder::Bgra,
            changed: self.changed.as_deref(),
        })
    }
}

impl Drop for Duplication {
    fn drop(&mut self) {
        self.unmap();
    }
}

/// The output showing this monitor and the graphics card it is attached to, which
/// on laptops with two is not necessarily the default one.
fn find_output(monitor_id: u32) -> anyhow::Result<(IDXGIAdapter1, IDXGIOutput)> {
    // SAFETY: plain COM enumeration; running past the end is reported as an error.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        for adapter in (0..).map_while(|i| factory.EnumAdapters1(i).ok()) {
            for output in (0..).map_while(|i| adapter.EnumOutputs(i).ok()) {
                if output.GetDesc()?.Monitor.0 as usize as u32 == monitor_id {
                    return Ok((adapter, output));
                }
            }
        }
    }
    anyhow::bail!("no graphics output shows this display")
}
