//! Maxim MAX17055ETB+T fuel gauge driver over Linux /dev/i2c-1 @ 0x36.
//!
//! Hardware constants match tools/kdm-osd/osd_hw.c:
//! - Battery Pack   : Nintendo Switch Lite HDH-003 (3.8V nom / 4.35V max, 3570 mAh)
//! - Sense Resistor : 0.01 Ohm (10 mOhm)

use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::io::AsRawFd;
use std::thread;
use std::time::Duration;

const I2C_DEV: &str = "/dev/i2c-1";
const I2C_RDWR: libc::c_ulong = 0x0707;
const I2C_M_RD: u16 = 0x0001;

const MAX17055_ADDR: u16 = 0x36;
const DESIGN_CAP_LSB: u16 = 7140; // 3570 mAh / 0.5 mAh (Rsense = 10 mOhm)
const DQACC_LSB: u16 = 223;       // 7140 / 32
const DPACC_LSB: u16 = 1599;      // (223 * 51200) / 7140 for VChg > 4.275V
const ICHGTERM_LSB: u16 = 730;    // ~114 mA / 0.15625 mA
const VEMPTY_CFG: u16 = 0xA561;   // 3.30V empty, 3.88V recovery

#[repr(C)]
struct I2cMsg {
    addr: u16,
    flags: u16,
    len: u16,
    buf: *mut u8,
}

#[repr(C)]
struct I2cRdwrIoctlData {
    msgs: *mut I2cMsg,
    nmsgs: u32,
}

#[derive(Debug, Clone, Copy)]
pub struct BatteryStatus {
    pub soc_pct: u8,
    pub voltage_mv: u32,
    pub current_ma: i32,
    pub charging: bool,
    pub full: bool,
    pub ttf_min: Option<u32>,
}

pub struct Max17055 {
    file: File,
}

impl Max17055 {
    pub fn open() -> io::Result<Self> {
        let file = OpenOptions::new().read(true).write(true).open(I2C_DEV)?;
        let dev = Self { file };

        let devname = dev.read_reg(0x21)?;
        if (devname & 0xFFF0) != 0x4010 {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("unexpected MAX17055 DevName: 0x{devname:04X}"),
            ));
        }

        dev.init_ez_config_if_needed()?;
        Ok(dev)
    }

    fn read_reg(&self, reg: u8) -> io::Result<u16> {
        let mut reg_buf = [reg];
        let mut val_buf = [0u8; 2];
        let mut msgs = [
            I2cMsg {
                addr: MAX17055_ADDR,
                flags: 0,
                len: 1,
                buf: reg_buf.as_mut_ptr(),
            },
            I2cMsg {
                addr: MAX17055_ADDR,
                flags: I2C_M_RD,
                len: 2,
                buf: val_buf.as_mut_ptr(),
            },
        ];
        let mut data = I2cRdwrIoctlData {
            msgs: msgs.as_mut_ptr(),
            nmsgs: 2,
        };
        let ret = unsafe { libc::ioctl(self.file.as_raw_fd(), I2C_RDWR as _, &mut data) };
        if ret < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(u16::from_le_bytes(val_buf))
    }

    fn write_reg(&self, reg: u8, val: u16) -> io::Result<()> {
        let bytes = val.to_le_bytes();
        let mut buf = [reg, bytes[0], bytes[1]];
        let mut msg = I2cMsg {
            addr: MAX17055_ADDR,
            flags: 0,
            len: 3,
            buf: buf.as_mut_ptr(),
        };
        let mut data = I2cRdwrIoctlData {
            msgs: &mut msg,
            nmsgs: 1,
        };
        let ret = unsafe { libc::ioctl(self.file.as_raw_fd(), I2C_RDWR as _, &mut data) };
        if ret < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn init_ez_config_if_needed(&self) -> io::Result<()> {
        let status = self.read_reg(0x00)?;
        let dcap = self.read_reg(0x18)?;

        if (status & 0x0002) == 0 && dcap == DESIGN_CAP_LSB {
            return Ok(());
        }

        let hibcfg = self.read_reg(0xBA)?;
        // Exit Hibernate per Maxim ModelGauge m5 EZ Guide
        self.write_reg(0x60, 0x0090)?;
        self.write_reg(0xBA, 0x0000)?;
        self.write_reg(0x60, 0x0000)?;

        self.write_reg(0x18, DESIGN_CAP_LSB)?;
        self.write_reg(0x45, DQACC_LSB)?;
        self.write_reg(0x1E, ICHGTERM_LSB)?;
        self.write_reg(0x3A, VEMPTY_CFG)?;
        self.write_reg(0x46, DPACC_LSB)?;
        self.write_reg(0xDB, 0x8400)?; // Refresh=1, VChg=1 (4.35V cell)

        for _ in 0..50 {
            if (self.read_reg(0xDB)? & 0x8000) == 0 {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }

        self.write_reg(0xBA, hibcfg)?;
        let st = self.read_reg(0x00)?;
        self.write_reg(0x00, st & !0x0002)?;
        thread::sleep(Duration::from_millis(150));
        Ok(())
    }

    pub fn read_status(&self) -> io::Result<BatteryStatus> {
        // Re-run EZ Config if POR bit is set (battery hot-plug)
        if let Ok(st) = self.read_reg(0x00) {
            if (st & 0x0002) != 0 {
                let _ = self.init_ez_config_if_needed();
            }
        }

        let repsoc_raw = self.read_reg(0x06)?;
        let vcell_raw = self.read_reg(0x09)?;
        let curr_raw = self.read_reg(0x0A)? as i16;
        let avgc_raw = self.read_reg(0x0B)? as i16;
        let ttf_raw = self.read_reg(0x20)?;

        let soc_pct = (((repsoc_raw as f32) / 256.0).round() as i32).clamp(0, 100) as u8;
        let voltage_mv = ((vcell_raw as f32) * 0.078125).round() as u32;
        let curr_ma = ((curr_raw as f32) * 0.15625).round() as i32;
        let avgc_ma = ((avgc_raw as f32) * 0.15625).round() as i32;

        let charging = curr_ma > 20 || avgc_ma > 20;
        let full = soc_pct >= 99;
        let ttf_min = if ttf_raw == 0xFFFF || !charging {
            None
        } else {
            Some((((ttf_raw as f32) * 5.625) / 60.0).round() as u32)
        };

        Ok(BatteryStatus {
            soc_pct,
            voltage_mv,
            current_ma: avgc_ma,
            charging,
            full,
            ttf_min,
        })
    }
}
