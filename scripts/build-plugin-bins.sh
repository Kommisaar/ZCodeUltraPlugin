#!/usr/bin/env bash
# Build the Rust MCP server and copy the native binary into
# plugins/zcode-session-context/bin/<platform>-<arch>/.
set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "${script_dir}/.." && pwd)"

cd "${root}"
cargo build --release -p zcode-session-context

case "$(uname -s)" in
  MINGW*|MSYS*|CYGWIN*|Windows_NT*) platform="win32" ;;
  Darwin*) platform="darwin" ;;
  *) platform="linux" ;;
esac

case "$(uname -m)" in
  x86_64|amd64|AMD64) arch="x64" ;;
  aarch64|arm64|ARM64) arch="arm64" ;;
  i386|i486|i586|i686|x86) arch="ia32" ;;
  *) arch="$(uname -m | tr '[:upper:]' '[:lower:]')" ;;
esac

exe_name="zcode-session-context"
if [[ "${platform}" == "win32" ]]; then
  exe_name="zcode-session-context.exe"
fi

source_path="${root}/target/release/${exe_name}"
if [[ ! -f "${source_path}" ]]; then
  echo "Build artifact not found: ${source_path}" >&2
  exit 1
fi

dest_dir="${root}/plugins/zcode-session-context/bin/${platform}-${arch}"
mkdir -p "${dest_dir}"
dest="${dest_dir}/${exe_name}"
cp -f "${source_path}" "${dest}"

size_bytes="$(wc -c < "${dest}" | tr -d '[:space:]')"
size_mb="$(awk -v bytes="${size_bytes}" 'BEGIN { printf "%.2f", bytes / 1048576 }')"
echo "Copied ${dest} (${size_mb} MB)"
if [[ "${platform}-${arch}" != "win32-x64" ]]; then
  echo "Note: .mcp.json is currently configured for win32-x64; update the command path for other platforms."
fi
