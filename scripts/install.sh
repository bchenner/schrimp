#!/usr/bin/env sh
# Schrimp (.smp) POSIX installer (macOS arm64 + Linux x64) with SHA-256 verification
set -eu
REPO="bchenner/schrimp"
INSTALL_DIR="${SCHRIMP_INSTALL_DIR:-$HOME/.local/bin}"
OS="$(uname -s)"
ARCH="$(uname -m)"
case "$OS-$ARCH" in
  Darwin-arm64) TARGET="aarch64-apple-darwin" ;;
  Linux-x86_64) TARGET="x86_64-unknown-linux-gnu" ;;
  *) echo "Unsupported platform: $OS-$ARCH" >&2; exit 1 ;;
esac
ARCHIVE="schrimp-${TARGET}.tar.gz"
BASE_URL="https://github.com/${REPO}/releases/latest/download"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
echo "Downloading ${ARCHIVE}..."
curl -fsSL "${BASE_URL}/${ARCHIVE}" -o "${TMP}/${ARCHIVE}"
curl -fsSL "${BASE_URL}/SHA256SUMS.txt" -o "${TMP}/SHA256SUMS.txt"
(cd "$TMP" && grep "${ARCHIVE}" SHA256SUMS.txt | (sha256sum -c - 2>/dev/null || shasum -a 256 -c -))
mkdir -p "$INSTALL_DIR"
tar -xzf "${TMP}/${ARCHIVE}" -C "$TMP"
cp "${TMP}/schrimp-${TARGET}/schrimp" "${TMP}/schrimp-${TARGET}/smp" "${TMP}/schrimp-${TARGET}/schrimp-gpu" "$INSTALL_DIR/"
chmod +x "${INSTALL_DIR}/schrimp" "${INSTALL_DIR}/smp" "${INSTALL_DIR}/schrimp-gpu"
echo "Installed schrimp, smp, and schrimp-gpu into ${INSTALL_DIR}"
