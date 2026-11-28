# kdm-rpikernel-charger

Minimal **PID 1** off-mode charging app (Rust) + `initramfs` for Raspberry Pi CM4 with:
- **SH8801A** 5.44" 1080×1920 MIPI DSI AMOLED (`/dev/fb0`)
- **MAX17055ETB+T** fuel gauge (`/dev/i2c-1 @ 0x36`, HDH-003 3570 mAh, 10 mΩ Rsense)
- **ATtiny84A** powerboard 3-pin handshake:
  - `GPIO 25` (`PA6`) — `PI_BOOT_TYPE` (`HIGH` = Charger Mode, `LOW` = Normal Boot)
  - `GPIO 5` (`PB0`, Active HIGH) — `PI_SHUTDOWN_REQ` (`HIGH` = MCU requests turn off)
  - `GPIO 6` (`PB1`) — `PI_SHUTDOWN_ACK` (`HIGH` = Pi online at boot, `LOW` on `poweroff` via `dtoverlay=gpio-poweroff`)

## 1. Build `kdm-charger-kernel.img` (in `kdm-rpikernel`)

```bash
cd /Users/nuttapong/VSCodeProjects/kdm-rpikernel
docker run --rm -v "$PWD:/kernel" kdm-kernel-builder bash -c "
  make ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- bcm2711_charger_defconfig &&
  make -j\$(nproc) ARCH=arm64 CROSS_COMPILE=aarch64-linux-gnu- Image
"
# Output: arch/arm64/boot/Image -> copy to /boot/firmware/kdm-charger-kernel.img
```

## 2. Build `charger_initramfs.cpio.gz` (this repo)

Using Docker (recommended on macOS):
```bash
docker build -t kdm-charger-builder .
docker run --rm -v "$PWD:/work" kdm-charger-builder bash scripts/build_initramfs.sh
# Output: dist/charger_initramfs.cpio.gz -> copy to /boot/firmware/charger_initramfs.cpio.gz
```

Or natively (if `rustup` + `aarch64-linux-gnu-gcc` are installed):
```bash
bash scripts/build_initramfs.sh
```

## 3. Deploy to CM4 `/boot/firmware/`

1. Copy `arch/arm64/boot/Image` → `/boot/firmware/kdm-charger-kernel.img`
2. Copy `dist/charger_initramfs.cpio.gz` → `/boot/firmware/charger_initramfs.cpio.gz`
3. Copy `boot/cmdline_charger.txt` → `/boot/firmware/cmdline_charger.txt`
4. Merge `boot/config.txt.snippet` into `/boot/firmware/config.txt`

> **ATtiny84A Firmware Tip:** When switching from Charger Mode → Full Boot (pulling `GPIO 25` `LOW`), ignore `PI_SHUTDOWN_ACK` (`GPIO 6`) briefly (~2–3 seconds) while the CM4 reboots so `MAIN_EN` is not cut during the reboot.
