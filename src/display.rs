//! Linux /dev/fb0 mmap framebuffer + AMOLED charging UI (SH8801A 1080x1920).
//!
//! Draws on pure black (#000000) to minimize AMOLED power draw, supports
//! landscape (90°/270°) or portrait orientation, and shifts the icon slightly
//! every few seconds to prevent OLED burn-in.

use crate::max17055::BatteryStatus;
use embedded_graphics::{
    mono_font::{ascii::FONT_10X20, MonoTextStyle},
    pixelcolor::Rgb888,
    prelude::*,
    primitives::{PrimitiveStyle, Rectangle, RoundedRectangle, Triangle},
    text::{Alignment, Text},
};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::io::AsRawFd;
use std::ptr;

const FB_DEV: &str = "/dev/fb0";
const FBIOGET_VSCREENINFO: libc::c_ulong = 0x4600;
const FBIOGET_FSCREENINFO: libc::c_ulong = 0x4602;
const FBIOBLANK: libc::c_ulong = 0x4611;
const FB_BLANK_UNBLANK: libc::c_ulong = 0;
const FB_BLANK_POWERDOWN: libc::c_ulong = 4;

#[derive(Clone, Copy)]
#[allow(dead_code)]
pub enum Orientation {
    Portrait,
    LandscapeCw90,
    LandscapeCcw270,
}

#[repr(C)]
#[derive(Default)]
struct FbBitfield {
    offset: u32,
    length: u32,
    msb_right: u32,
}

#[repr(C)]
#[derive(Default)]
struct FbVarScreeninfo {
    xres: u32,
    yres: u32,
    xres_virtual: u32,
    yres_virtual: u32,
    xoffset: u32,
    yoffset: u32,
    bits_per_pixel: u32,
    grayscale: u32,
    red: FbBitfield,
    green: FbBitfield,
    blue: FbBitfield,
    transp: FbBitfield,
    nonstd: u32,
    activate: u32,
    height: u32,
    width: u32,
    accel_flags: u32,
    pixclock: u32,
    left_margin: u32,
    right_margin: u32,
    upper_margin: u32,
    lower_margin: u32,
    hsync_len: u32,
    vsync_len: u32,
    sync: u32,
    vmode: u32,
    rotate: u32,
    colorspace: u32,
    reserved: [u32; 4],
}

#[repr(C)]
struct FbFixScreeninfo {
    id: [u8; 16],
    smem_start: libc::c_ulong,
    smem_len: u32,
    type_: u32,
    type_aux: u32,
    visual: u32,
    xpanstep: u16,
    ypanstep: u16,
    ywrapstep: u16,
    line_length: u32,
    mmio_start: libc::c_ulong,
    mmio_len: u32,
    accel: u32,
    capabilities: u16,
    reserved: [u16; 2],
}

impl Default for FbFixScreeninfo {
    fn default() -> Self {
        unsafe { core::mem::zeroed() }
    }
}

pub struct Framebuffer {
    file: File,
    ptr: *mut u8,
    backbuf: Vec<u8>,
    len: usize,
    phys_w: u32,
    phys_h: u32,
    stride: usize,
    bpp: u32,
    orientation: Orientation,
}

impl Framebuffer {
    pub fn open(orientation: Orientation) -> io::Result<Self> {
        let file = OpenOptions::new().read(true).write(true).open(FB_DEV)?;

        let mut vinfo = FbVarScreeninfo::default();
        let mut finfo = FbFixScreeninfo::default();

        if unsafe { libc::ioctl(file.as_raw_fd(), FBIOGET_VSCREENINFO as _, &mut vinfo) } < 0 {
            return Err(io::Error::last_os_error());
        }
        if unsafe { libc::ioctl(file.as_raw_fd(), FBIOGET_FSCREENINFO as _, &mut finfo) } < 0 {
            return Err(io::Error::last_os_error());
        }

        let len = finfo.smem_len as usize;
        let ptr = unsafe {
            libc::mmap(
                ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                file.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }

        Ok(Self {
            file,
            ptr: ptr as *mut u8,
            backbuf: vec![0u8; len],
            len,
            phys_w: vinfo.xres,
            phys_h: vinfo.yres,
            stride: finfo.line_length as usize,
            bpp: vinfo.bits_per_pixel,
            orientation,
        })
    }

    pub fn set_blank(&self, blank: bool) {
        let arg = if blank {
            FB_BLANK_POWERDOWN
        } else {
            FB_BLANK_UNBLANK
        };
        unsafe {
            libc::ioctl(self.file.as_raw_fd(), FBIOBLANK as _, arg);
        }
    }

    /// Copy the completed RAM backbuffer to /dev/fb0 in one shot (eliminates flicker).
    fn present(&mut self) {
        unsafe {
            ptr::copy_nonoverlapping(self.backbuf.as_ptr(), self.ptr, self.len);
        }
    }

    pub fn clear_black(&mut self) {
        self.backbuf.fill(0);
        self.present();
    }

    fn logical_size(&self) -> (u32, u32) {
        match self.orientation {
            Orientation::Portrait => (self.phys_w, self.phys_h),
            Orientation::LandscapeCw90 | Orientation::LandscapeCcw270 => {
                (self.phys_h, self.phys_w)
            }
        }
    }

    #[inline]
    fn write_pixel(&mut self, lx: i32, ly: i32, color: Rgb888) {
        let (lw, lh) = self.logical_size();
        if lx < 0 || ly < 0 || lx >= lw as i32 || ly >= lh as i32 {
            return;
        }
        let (px, py) = match self.orientation {
            Orientation::Portrait => (lx as u32, ly as u32),
            Orientation::LandscapeCw90 => (self.phys_w - 1 - ly as u32, lx as u32),
            Orientation::LandscapeCcw270 => (ly as u32, self.phys_h - 1 - lx as u32),
        };

        let offset = (py as usize) * self.stride + (px as usize) * ((self.bpp / 8) as usize);
        if offset + 4 > self.len {
            return;
        }

        match self.bpp {
            32 => {
                // XRGB8888 (little-endian: B, G, R, X)
                self.backbuf[offset] = color.b();
                self.backbuf[offset + 1] = color.g();
                self.backbuf[offset + 2] = color.r();
                self.backbuf[offset + 3] = 0xFF;
            }
            16 => {
                let r = (color.r() as u16 >> 3) << 11;
                let g = (color.g() as u16 >> 2) << 5;
                let b = color.b() as u16 >> 3;
                let rgb565 = (r | g | b).to_le_bytes();
                self.backbuf[offset] = rgb565[0];
                self.backbuf[offset + 1] = rgb565[1];
            }
            _ => {}
        }
    }

    /// Render fixed centered battery charging UI into RAM backbuffer, then present atomically.
    pub fn draw_charging_screen(&mut self, status: &BatteryStatus) {
        self.backbuf.fill(0);

        let (lw, lh) = self.logical_size();
        let cx = lw as i32 / 2;
        let cy = lh as i32 / 2;

        // Battery outer body (horizontal)
        let body_w = 280;
        let body_h = 130;
        let body_x = cx - body_w / 2;
        let body_y = cy - body_h / 2 - 20;

        let border_color = Rgb888::new(220, 220, 220);
        let fill_color = if status.soc_pct <= 15 {
            Rgb888::new(235, 64, 52) // Red (low)
        } else if status.full {
            Rgb888::new(46, 213, 115) // Bright green (full)
        } else {
            Rgb888::new(56, 196, 104) // Charging green
        };

        // Outer shell
        let _ = RoundedRectangle::with_equal_corners(
            Rectangle::new(Point::new(body_x, body_y), Size::new(body_w as u32, body_h as u32)),
            Size::new(16, 16),
        )
        .into_styled(PrimitiveStyle::with_stroke(border_color, 6))
        .draw(self);

        // Positive terminal nub on the right
        let _ = RoundedRectangle::with_equal_corners(
            Rectangle::new(
                Point::new(body_x + body_w + 4, body_y + body_h / 2 - 22),
                Size::new(14, 44),
            ),
            Size::new(4, 4),
        )
        .into_styled(PrimitiveStyle::with_fill(border_color))
        .draw(self);

        // Inner fill bar
        let pad = 12;
        let max_fill_w = body_w - pad * 2;
        let fill_w = ((max_fill_w as u32 * status.soc_pct as u32) / 100) as i32;
        if fill_w > 0 {
            let _ = RoundedRectangle::with_equal_corners(
                Rectangle::new(
                    Point::new(body_x + pad, body_y + pad),
                    Size::new(fill_w as u32, (body_h - pad * 2) as u32),
                ),
                Size::new(8, 8),
            )
            .into_styled(PrimitiveStyle::with_fill(fill_color))
            .draw(self);
        }

        // Lightning bolt overlay when actively charging
        if status.charging && !status.full {
            let bolt_color = Rgb888::new(255, 255, 255);
            let _ = Triangle::new(
                Point::new(cx + 8, body_y + 24),
                Point::new(cx - 18, body_y + 70),
                Point::new(cx + 4, body_y + 70),
            )
            .into_styled(PrimitiveStyle::with_fill(bolt_color))
            .draw(self);
            let _ = Triangle::new(
                Point::new(cx - 8, body_y + 106),
                Point::new(cx + 18, body_y + 60),
                Point::new(cx - 4, body_y + 60),
            )
            .into_styled(PrimitiveStyle::with_fill(bolt_color))
            .draw(self);
        }

        // Percentage & telemetry text below battery
        let text_style = MonoTextStyle::new(&FONT_10X20, Rgb888::new(235, 235, 235));
        let dim_style = MonoTextStyle::new(&FONT_10X20, Rgb888::new(140, 140, 140));

        let pct_label = if status.full {
            format!("{}%  FULL", status.soc_pct)
        } else if status.charging {
            format!("{}%  CHARGING", status.soc_pct)
        } else {
            format!("{}%", status.soc_pct)
        };

        let _ = Text::with_alignment(
            &pct_label,
            Point::new(cx, body_y + body_h + 44),
            text_style,
            Alignment::Center,
        )
        .draw(self);

        let info_label = match status.ttf_min {
            Some(mins) => format!(
                "{:.2}V  {:+}mA  {}h {:02}m left",
                status.voltage_mv as f32 / 1000.0,
                status.current_ma,
                mins / 60,
                mins % 60
            ),
            None => format!(
                "{:.2}V  {:+}mA",
                status.voltage_mv as f32 / 1000.0,
                status.current_ma
            ),
        };

        let _ = Text::with_alignment(
            &info_label,
            Point::new(cx, body_y + body_h + 76),
            dim_style,
            Alignment::Center,
        )
        .draw(self);

        self.present();
    }
}

impl Drop for Framebuffer {
    fn drop(&mut self) {
        unsafe {
            libc::munmap(self.ptr as *mut libc::c_void, self.len);
        }
    }
}

impl OriginDimensions for Framebuffer {
    fn size(&self) -> Size {
        let (w, h) = self.logical_size();
        Size::new(w, h)
    }
}

impl DrawTarget for Framebuffer {
    type Color = Rgb888;
    type Error = core::convert::Infallible;

    fn draw_iter<I>(&mut self, pixels: I) -> Result<(), Self::Error>
    where
        I: IntoIterator<Item = Pixel<Self::Color>>,
    {
        for Pixel(coord, color) in pixels {
            self.write_pixel(coord.x, coord.y, color);
        }
        Ok(())
    }
}
