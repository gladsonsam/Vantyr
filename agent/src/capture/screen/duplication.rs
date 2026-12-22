//! Windows desktop duplication (DXGI): the GPU hands over the finished desktop
//! and says when it changed. Works on the lock and sign-in screens too, since the
//! capture worker runs as SYSTEM on the desktop that owns input.
//!
//! Uses `DuplicateOutput`, which always delivers 8-bit BGRA (also from HDR
//! desktops) and does not depend on the process's DPI awareness.

use std::time::Duration;

use anyhow::Context;
use windows::core::Interface;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_FLAG, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_ROTATION_IDENTITY, DXGI_MODE_ROTATION_UNSPECIFIED,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput, IDXGIOutput1,
    IDXGIOutputDuplication, IDXGIResource, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
};

use super::source::{Picture, PixelOrder};

pub(super) struct Duplication {
    context: ID3D11DeviceContext,
    duplication: IDXGIOutputDuplication,
    /// CPU-readable copy of the desktop, reused for every frame.
    staging: ID3D11Texture2D,
    width: u32,
    height: u32,
    pixels: Vec<u8>,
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
                context,
                duplication,
                staging: staging.context("no staging texture")?,
                width: mode.Width,
                height: mode.Height,
                pixels: vec![0; mode.Width as usize * mode.Height as usize * 4],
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
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(false),
                other => other?,
            }
            // A zero present time means only the pointer moved. The browser draws
            // its own pointer, so there is nothing to send.
            let copied = match &resource {
                Some(resource) if info.LastPresentTime != 0 => resource
                    .cast::<ID3D11Texture2D>()
                    .map(|desktop| self.context.CopyResource(&self.staging, &desktop))
                    .map(|()| true),
                _ => Ok(false),
            };
            self.duplication.ReleaseFrame()?;
            if !copied? {
                return Ok(false);
            }
        }
        self.read_staging()?;
        Ok(true)
    }

    /// Copy the staging texture into `pixels`, dropping the driver's row padding.
    fn read_staging(&mut self) -> anyhow::Result<()> {
        let row = self.width as usize * 4;
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: while mapped, the texture is `height` rows of `RowPitch` bytes,
        // each holding at least `row` bytes of pixels. It is unmapped before return.
        unsafe {
            self.context
                .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let pitch = mapped.RowPitch as usize;
            let usable = pitch >= row && !mapped.pData.is_null();
            if usable {
                let source = mapped.pData.cast::<u8>();
                for (y, target) in self.pixels.chunks_exact_mut(row).enumerate() {
                    target.copy_from_slice(std::slice::from_raw_parts(source.add(y * pitch), row));
                }
            }
            self.context.Unmap(&self.staging, 0);
            anyhow::ensure!(usable, "unexpected texture layout");
        }
        Ok(())
    }

    pub fn picture(&self) -> Picture<'_> {
        Picture {
            pixels: &self.pixels,
            width: self.width,
            height: self.height,
            order: PixelOrder::Bgra,
        }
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
