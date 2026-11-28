#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

TARGET="aarch64-unknown-linux-musl"
BIN_PATH="target/${TARGET}/release/kdm-charger"
STAGE_DIR="dist/initramfs_root"
OUT_IMG="dist/charger_initramfs.cpio.gz"

echo "[1/3] Building static Rust binary (${TARGET})..."
cargo build --release --target "${TARGET}"

echo "[2/3] Staging minimal initramfs root..."
rm -rf "${STAGE_DIR}"
mkdir -p "${STAGE_DIR}/dev" "${STAGE_DIR}/proc" "${STAGE_DIR}/sys"
cp "${BIN_PATH}" "${STAGE_DIR}/charger"
chmod 0755 "${STAGE_DIR}/charger"

echo "[3/3] Packing ${OUT_IMG}..."
(
    cd "${STAGE_DIR}"
    find . -print0 | cpio --null -ov --format=newc 2>/dev/null | gzip -9 > "${REPO_ROOT}/${OUT_IMG}"
)

ls -lh "${OUT_IMG}"
echo "Done! Copy ${OUT_IMG} to /boot/firmware/charger_initramfs.cpio.gz on your CM4."
