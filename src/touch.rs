//! Non-blocking Linux evdev touch/input watcher (/dev/input/event0..15) for tap-to-wake.
//!
//! Continuously discovers late-probing input devices (such as Goodix GT9886, which
//! registers asynchronously after HDMI/USB devices).

use std::fs::{File, OpenOptions};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;

const MAX_EVENT_DEVS: usize = 16;

pub struct TouchWatcher {
    devices: [Option<File>; MAX_EVENT_DEVS],
}

impl TouchWatcher {
    pub fn new() -> Self {
        let mut watcher = Self {
            devices: std::array::from_fn(|_| None),
        };
        watcher.rescan();
        watcher
    }

    /// Opens any newly-appeared /dev/input/event0..15 devices that aren't open yet.
    pub fn rescan(&mut self) {
        let mut drain = [0u8; 512];
        for idx in 0..MAX_EVENT_DEVS {
            if self.devices[idx].is_some() {
                continue;
            }
            let path = format!("/dev/input/event{idx}");
            if let Ok(mut file) = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&path)
            {
                // Drain any initial state events on open
                while matches!(file.read(&mut drain), Ok(n) if n > 0) {}
                self.devices[idx] = Some(file);
            }
        }
    }

    /// Drains pending input events and returns true if any touch/input occurred.
    pub fn poll_touched(&mut self) -> bool {
        let mut touched = false;
        let mut buf = [0u8; 512];
        for slot in &mut self.devices {
            if let Some(dev) = slot.as_mut() {
                loop {
                    match dev.read(&mut buf) {
                        Ok(n) if n > 0 => touched = true,
                        _ => break,
                    }
                }
            }
        }
        touched
    }
}
