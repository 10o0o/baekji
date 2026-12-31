#!/usr/bin/env sh
set -eu

REPO="10o0o/baekji"
INSTALL_DIR="${BAEKJI_INSTALL_DIR:-$HOME/.local/bin}"
VERSION="${BAEKJI_VERSION:-latest}"
LIBC="${BAEKJI_LIBC:-musl}"
ALIAS_BKJ="${BAEKJI_ALIAS_BKJ:-0}"
DRY_RUN=0

usage() {
  cat <<'EOF'
Install baekji (prebuilt native Rust binary from GitHub Releases)

Usage:
  curl -fsSL https://raw.githubusercontent.com/10o0o/baekji/main/install.sh | sh
  sh install.sh [--version v0.0.2] [--dir ~/.local/bin] [--alias-bkj] [--dry-run]

Environment variables:
  BAEKJI_INSTALL_DIR   Target bin directory (default: ~/.local/bin)
  BAEKJI_VERSION       Release tag such as v0.0.2 (default: latest)
  BAEKJI_LIBC          Linux libc variant: musl (default) or gnu
  BAEKJI_ALIAS_BKJ     Set to 1 to also create a `bkj` symlink (default: 0)
EOF
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --version)
      [ "$#" -ge 2 ] || { echo "error: --version requires a value" >&2; exit 2; }
      VERSION="$2"
      shift 2
      ;;
    --dir)
      [ "$#" -ge 2 ] || { echo "error: --dir requires a value" >&2; exit 2; }
      INSTALL_DIR="$2"
      shift 2
      ;;
    --alias-bkj)
      ALIAS_BKJ=1
      shift
      ;;
    --dry-run)
      DRY_RUN=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "error: unknown option '$1' (try --help)" >&2
      exit 2
      ;;
  esac
done

detect_asset() {
  os="$(uname -s)"
  arch="$(uname -m)"
  case "$os" in
    Darwin)
      case "$arch" in
        arm64|aarch64) echo "baekji-macos-arm64.tar.gz" ;;
        x86_64|amd64) echo "baekji-macos-x86_64.tar.gz" ;;
        *)
          echo "error: unsupported macOS architecture '$arch'" >&2
          exit 1
          ;;
      esac
      ;;
    Linux)
      case "$arch" in
        x86_64|amd64)
          case "$LIBC" in
            musl) echo "baekji-linux-x86_64-musl.tar.gz" ;;
            gnu) echo "baekji-linux-x86_64.tar.gz" ;;
            *)
              echo "error: invalid BAEKJI_LIBC='$LIBC' (expected musl or gnu)" >&2
              exit 1
              ;;
          esac
          ;;
        aarch64|arm64)
          echo "baekji-linux-aarch64-musl.tar.gz"
          ;;
        *)
          echo "error: unsupported Linux architecture '$arch' (use 'cargo install baekji')" >&2
          exit 1
          ;;
      esac
      ;;
    *)
      echo "error: unsupported OS '$os' (use 'cargo install baekji')" >&2
      exit 1
      ;;
  esac
}

sha256_file() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | awk '{print $1}'
  else
    echo "error: neither sha256sum nor shasum found to verify checksum" >&2
    exit 1
  fi
}

need_cmd() {
  command -v "$1" >/dev/null 2>&1 || {
    echo "error: required command '$1' not found" >&2
    exit 1
  }
}

ASSET="$(detect_asset)"
if [ "$VERSION" = "latest" ]; then
  BASE_URL="https://github.com/${REPO}/releases/latest/download"
else
  case "$VERSION" in
    v*) TAG="$VERSION" ;;
    *) TAG="v${VERSION}" ;;
  esac
  BASE_URL="https://github.com/${REPO}/releases/download/${TAG}"
fi

ARCHIVE_URL="${BASE_URL}/${ASSET}"
CHECKSUM_URL="${ARCHIVE_URL}.sha256"

if [ "$DRY_RUN" = "1" ]; then
  echo "asset=${ASSET}"
  echo "url=${ARCHIVE_URL}"
  echo "checksum=${CHECKSUM_URL}"
  echo "install_dir=${INSTALL_DIR}"
  exit 0
fi

need_cmd curl
need_cmd tar

TMP_DIR="$(mktemp -d)"
cleanup() {
  rm -rf "$TMP_DIR"
}
trap cleanup EXIT INT TERM

echo "Downloading ${ASSET}..."
curl -fsSL "$ARCHIVE_URL" -o "${TMP_DIR}/${ASSET}"
curl -fsSL "$CHECKSUM_URL" -o "${TMP_DIR}/${ASSET}.sha256"

EXPECTED_SHA="$(awk '{print $1}' "${TMP_DIR}/${ASSET}.sha256")"
ACTUAL_SHA="$(sha256_file "${TMP_DIR}/${ASSET}")"
if [ -z "$EXPECTED_SHA" ] || [ "$EXPECTED_SHA" != "$ACTUAL_SHA" ]; then
  echo "error: SHA-256 checksum mismatch for ${ASSET}" >&2
  echo "  expected: ${EXPECTED_SHA}" >&2
  echo "  actual:   ${ACTUAL_SHA}" >&2
  exit 1
fi

tar -xzf "${TMP_DIR}/${ASSET}" -C "$TMP_DIR" baekji
mkdir -p "$INSTALL_DIR"

TARGET_BIN="${INSTALL_DIR}/baekji"
STAGED_BIN="${INSTALL_DIR}/.baekji.tmp.$$"
cp "${TMP_DIR}/baekji" "$STAGED_BIN"
chmod 755 "$STAGED_BIN"
mv -f "$STAGED_BIN" "$TARGET_BIN"

if [ "$ALIAS_BKJ" = "1" ]; then
  ln -sfn "$TARGET_BIN" "${INSTALL_DIR}/bkj"
fi

INSTALLED_VER="$("$TARGET_BIN" --version 2>/dev/null || true)"
echo "Installed ${INSTALLED_VER:-baekji} -> ${TARGET_BIN}"
if [ "$ALIAS_BKJ" = "1" ]; then
  echo "Linked shortcut -> ${INSTALL_DIR}/bkj"
fi

case ":${PATH}:" in
  *":${INSTALL_DIR}:"*) ;;
  *)
    echo ""
    echo "Note: ${INSTALL_DIR} is not in your PATH. Add it with:"
    echo "  export PATH=\"${INSTALL_DIR}:\$PATH\""
    ;;
esac
