#!/bin/sh
# Install the latest static derecho binary from GitHub Releases.
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/gig3m/derecho/main/scripts/install.sh | sh
#   DERECHO_VERSION=v0.4.0 INSTALL_DIR="$HOME/.local/bin" sh install.sh
set -eu

REPO="${DERECHO_REPO:-gig3m/derecho}"
VERSION="${DERECHO_VERSION:-latest}"
INSTALL_DIR="${INSTALL_DIR:-/usr/local/bin}"

OS="$(uname -s)"
ARCH="$(uname -m)"

case "${OS}/${ARCH}" in
  Linux/x86_64|Linux/amd64)
    ARTIFACT="derecho-linux-x86_64-musl"
    ;;
  Darwin/arm64|Darwin/aarch64)
    ARTIFACT="derecho-darwin-aarch64"
    ;;
  *)
    echo "error: unsupported platform ${OS}/${ARCH} (prebuilt binaries: Linux x86_64 musl, macOS arm64)" >&2
    exit 1
    ;;
esac

if [ "$VERSION" = "latest" ]; then
  BASE_URL="https://github.com/${REPO}/releases/latest/download"
else
  BASE_URL="https://github.com/${REPO}/releases/download/${VERSION}"
fi

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

echo "Downloading ${ARTIFACT} (${VERSION})..."
curl -fsSL "${BASE_URL}/${ARTIFACT}" -o "${TMP_DIR}/${ARTIFACT}"
curl -fsSL "${BASE_URL}/${ARTIFACT}.sha256" -o "${TMP_DIR}/${ARTIFACT}.sha256"

echo "Verifying SHA-256 checksum..."
if command -v sha256sum >/dev/null 2>&1; then
  (cd "$TMP_DIR" && sha256sum -c "${ARTIFACT}.sha256")
elif command -v shasum >/dev/null 2>&1; then
  (cd "$TMP_DIR" && shasum -a 256 -c "${ARTIFACT}.sha256")
else
  echo "warning: sha256sum/shasum not found; skipping checksum check" >&2
fi

mkdir -p "$INSTALL_DIR" 2>/dev/null || sudo mkdir -p "$INSTALL_DIR"
if [ -w "$INSTALL_DIR" ]; then
  install -m 755 "${TMP_DIR}/${ARTIFACT}" "${INSTALL_DIR}/derecho"
else
  sudo install -m 755 "${TMP_DIR}/${ARTIFACT}" "${INSTALL_DIR}/derecho"
fi

echo "Installed derecho -> ${INSTALL_DIR}/derecho"
"${INSTALL_DIR}/derecho" --version
