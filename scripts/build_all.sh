#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

"$SCRIPT_DIR/build_linux.sh"
"$SCRIPT_DIR/build_windows.sh"

echo "==> All binaries built successfully!"
