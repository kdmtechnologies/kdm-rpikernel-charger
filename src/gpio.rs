//! Linux GPIO character device (/dev/gpiochip0) handshake for ATtiny84A powerboard.
//!
//! Pin mapping (CM4 BCM2711 <-> ATtiny84A PD MCU):
//! - GPIO 25 : PI_BOOT_TYPE    (PA6: HIGH = Charger Mode, LOW = Normal/Full OS Boot)
//! - GPIO 5  : PI_SHUTDOWN_REQ (PB0: Active HIGH: HIGH = MCU requests turn off)
//! - GPIO 6  : PI_SHUTDOWN_ACK (PB1: HIGH = Pi online, LOW = Pi shut down)
//!             Note: dtoverlay=gpio-poweroff,gpiopin=6,active_low=1 automatically
//!             drives GPIO 6 LOW at the end of Linux poweroff.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::io::{AsRawFd, FromRawFd};

const GPIOCHIP_DEV: &str = "/dev/gpiochip0";
const GPIOHANDLES_MAX: usize = 64;

const GPIOHANDLE_REQUEST_INPUT: u32 = 1 << 0;
const GPIOHANDLE_REQUEST_ACTIVE_LOW: u32 = 1 << 2;

const fn iowr(ty: u32, nr: u32, size: usize) -> libc::c_ulong {
    ((3u32 << 30) | ((size as u32) << 16) | (ty << 8) | nr) as libc::c_ulong
}

#[repr(C)]
struct GpioHandleRequest {
    lineoffsets: [u32; GPIOHANDLES_MAX],
    flags: u32,
    default_values: [u8; GPIOHANDLES_MAX],
    consumer_label: [u8; 32],
    lines: u32,
    fd: i32,
}

#[repr(C)]
struct GpioHandleData {
    values: [u8; GPIOHANDLES_MAX],
}

const GPIO_GET_LINEHANDLE_IOCTL: libc::c_ulong =
    iowr(0xB4, 0x03, core::mem::size_of::<GpioHandleRequest>());
const GPIOHANDLE_GET_LINE_VALUES_IOCTL: libc::c_ulong =
    iowr(0xB4, 0x08, core::mem::size_of::<GpioHandleData>());

pub struct GpioInput {
    line_file: File,
}

impl GpioInput {
    pub fn open(pin: u32, active_low: bool, label: &str) -> io::Result<Self> {
        let chip = OpenOptions::new().read(true).write(true).open(GPIOCHIP_DEV)?;

        let mut req = GpioHandleRequest {
            lineoffsets: [0; GPIOHANDLES_MAX],
            flags: GPIOHANDLE_REQUEST_INPUT
                | if active_low {
                    GPIOHANDLE_REQUEST_ACTIVE_LOW
                } else {
                    0
                },
            default_values: [0; GPIOHANDLES_MAX],
            consumer_label: [0; 32],
            lines: 1,
            fd: -1,
        };
        req.lineoffsets[0] = pin;

        let bytes = label.as_bytes();
        let copy_len = bytes.len().min(31);
        req.consumer_label[..copy_len].copy_from_slice(&bytes[..copy_len]);

        let ret = unsafe {
            libc::ioctl(
                chip.as_raw_fd(),
                GPIO_GET_LINEHANDLE_IOCTL as _,
                &mut req,
            )
        };
        if ret < 0 || req.fd < 0 {
            return Err(io::Error::last_os_error());
        }

        let line_file = unsafe { File::from_raw_fd(req.fd) };
        Ok(Self { line_file })
    }

    /// Returns true if the line is currently asserted (accounting for `active_low`).
    pub fn is_active(&self) -> io::Result<bool> {
        let mut data = GpioHandleData {
            values: [0; GPIOHANDLES_MAX],
        };
        let ret = unsafe {
            libc::ioctl(
                self.line_file.as_raw_fd(),
                GPIOHANDLE_GET_LINE_VALUES_IOCTL as _,
                &mut data,
            )
        };
        if ret < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(data.values[0] != 0)
    }
}
