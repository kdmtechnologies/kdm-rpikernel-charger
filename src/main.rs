mod display;
mod gpio;
mod max17055;
mod touch;

use display::{Framebuffer, Orientation};
use gpio::GpioInput;
use max17055::{BatteryStatus, Max17055};
use std::thread;
use std::time::{Duration, Instant};
use touch::TouchWatcher;

// CM4 GPIO Pin Map (matches ATtiny84A PD MCU)
const GPIO_BOOT_MODE: u32 = 25;    // PA6 -> GPIO 25: HIGH = Charger Mode, LOW = Full OS Boot
const GPIO_SHUTDOWN_REQ: u32 = 5;  // PB0 -> GPIO 5 : Active HIGH (HIGH = MCU requests shutdown)

// Timing constants
const POLL_INTERVAL: Duration = Duration::from_millis(50);
const DEBOUNCE_TICKS: u8 = 2; // 2 * 50ms = 100ms continuous assertion
const UI_REFRESH_INTERVAL: Duration = Duration::from_secs(1);
const SCREEN_TIMEOUT: Duration = Duration::from_secs(15);

// Matches cmdline.txt video=DSI-1:1080x1920,rotate=270
const PANEL_ORIENTATION: Orientation = Orientation::LandscapeCcw270;

fn trigger_reboot(power_off: bool) -> ! {
    unsafe {
        libc::sync();
        let cmd = if power_off {
            libc::LINUX_REBOOT_CMD_POWER_OFF
        } else {
            libc::LINUX_REBOOT_CMD_RESTART
        };
        libc::reboot(cmd);
    }
    loop {
        thread::sleep(Duration::from_secs(1));
    }
}

fn wait_for_device<T, F: Fn() -> std::io::Result<T>>(name: &str, f: F) -> Option<T> {
    for _ in 0..100 {
        if let Ok(dev) = f() {
            return Some(dev);
        }
        thread::sleep(Duration::from_millis(100));
    }
    eprintln!("kdm-charger: timed out waiting for {name}");
    None
}

fn mount_virtual_fs() {
    use std::ffi::CString;
    let mounts = [
        ("devtmpfs", "/dev", "devtmpfs"),
        ("proc", "/proc", "proc"),
        ("sysfs", "/sys", "sysfs"),
    ];
    for (src, dst, fstype) in mounts {
        if let (Ok(s), Ok(d), Ok(t)) = (CString::new(src), CString::new(dst), CString::new(fstype)) {
            unsafe {
                libc::mount(s.as_ptr(), d.as_ptr(), t.as_ptr(), 0, std::ptr::null());
            }
        }
    }
}

fn main() {
    mount_virtual_fs();

    // 1. Open GPIO handshake lines as early as possible
    let boot_mode = wait_for_device("GPIO 25 (BOOT_MODE)", || {
        // active_low = true so `is_active()` means "GPIO 25 is LOW -> Full Boot!"
        GpioInput::open(GPIO_BOOT_MODE, true, "kdm-boot-mode")
    });
    let shutdown_req = wait_for_device("GPIO 5 (PI_SHUTDOWN_REQ)", || {
        // active_low = false so `is_active()` means "GPIO 5 is HIGH -> MCU requests shutdown!"
        GpioInput::open(GPIO_SHUTDOWN_REQ, false, "kdm-shutdown-req")
    });

    // Immediate check: if GPIO 25 is already LOW, reboot straight into Full OS
    if let Some(ref pin) = boot_mode {
        if pin.is_active().unwrap_or(false) {
            thread::sleep(Duration::from_millis(80));
            if pin.is_active().unwrap_or(false) {
                trigger_reboot(false);
            }
        }
    }

    // 2. Open AMOLED framebuffer (/dev/fb0), MAX17055 fuel gauge (/dev/i2c-1), and GT9886 touch
    let mut fb = wait_for_device("/dev/fb0", || Framebuffer::open(PANEL_ORIENTATION));
    let fuel_gauge = wait_for_device("MAX17055 (/dev/i2c-1)", Max17055::open);
    let mut touch_watcher = TouchWatcher::new();

    if let Some(ref mut f) = fb {
        f.set_blank(false);
        f.clear_black();
    }

    let mut full_boot_ticks: u8 = 0;
    let mut shutdown_ticks: u8 = 0;
    let mut last_ui_update = Instant::now() - UI_REFRESH_INTERVAL;
    let mut screen_on_since = Instant::now();
    let mut screen_blanked = false;
    let mut touch_rescan_at = Instant::now() + Duration::from_secs(1);

    let mut last_status = BatteryStatus {
        soc_pct: 0,
        voltage_mv: 0,
        current_ma: 0,
        charging: true,
        full: false,
        ttf_min: None,
    };

    loop {
        // Periodically scan for late-probing input devices (Goodix GT9886 probes async)
        if Instant::now() >= touch_rescan_at {
            touch_watcher.rescan();
            touch_rescan_at = Instant::now() + Duration::from_secs(2);
        }

        // Tap-to-wake: any touch on GT9886 brings the charging screen back up for SCREEN_TIMEOUT
        if touch_watcher.poll_touched() {
            screen_on_since = Instant::now();
            if screen_blanked {
                screen_blanked = false;
                if let Some(ref fg) = fuel_gauge {
                    if let Ok(st) = fg.read_status() {
                        last_status = st;
                    }
                }
                if let Some(ref mut f) = fb {
                    f.draw_charging_screen(&last_status);
                }
                last_ui_update = Instant::now();
            }
        }

        // Check GPIO 25 (LOW -> reboot into Full OS)
        if let Some(ref pin) = boot_mode {
            if pin.is_active().unwrap_or(false) {
                full_boot_ticks = full_boot_ticks.saturating_add(1);
                if full_boot_ticks >= DEBOUNCE_TICKS {
                    if let Some(ref mut f) = fb {
                        f.clear_black();
                    }
                    trigger_reboot(false);
                }
            } else {
                full_boot_ticks = 0;
            }
        }

        // Check GPIO 5 (Active HIGH -> ATtiny requests clean shutdown)
        if let Some(ref pin) = shutdown_req {
            if pin.is_active().unwrap_or(false) {
                shutdown_ticks = shutdown_ticks.saturating_add(1);
                if shutdown_ticks >= DEBOUNCE_TICKS {
                    if let Some(ref mut f) = fb {
                        f.clear_black();
                        f.set_blank(true);
                    }
                    // Triggers dtoverlay=gpio-poweroff,gpiopin=6,active_low=1
                    trigger_reboot(true);
                }
            } else {
                shutdown_ticks = 0;
            }
        }

        // Update MAX17055 telemetry & AMOLED UI every 1s (while screen is awake)
        if last_ui_update.elapsed() >= UI_REFRESH_INTERVAL {
            last_ui_update = Instant::now();

            if let Some(ref fg) = fuel_gauge {
                if let Ok(st) = fg.read_status() {
                    last_status = st;
                }
            }

            if !screen_blanked {
                if screen_on_since.elapsed() >= SCREEN_TIMEOUT {
                    if let Some(ref mut f) = fb {
                        // On AMOLED, pure black turns all pixels off with instant tap-to-wake
                        f.clear_black();
                    }
                    screen_blanked = true;
                } else if let Some(ref mut f) = fb {
                    f.draw_charging_screen(&last_status);
                }
            }
        }

        thread::sleep(POLL_INTERVAL);
    }
}
