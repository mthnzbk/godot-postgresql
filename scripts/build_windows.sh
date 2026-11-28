#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
RUST_DIR="$ROOT_DIR/rust"
OUT_DIR="$ROOT_DIR/addons/godot_postgresql/bin/windows"

mkdir -p "$OUT_DIR"

TARGET="${WINDOWS_TARGET:-x86_64-pc-windows-gnu}"

echo "==> Building GodotPostgreSQL for Windows x86_64 ($TARGET, release)..."
if [[ "$TARGET" == "x86_64-pc-windows-msvc" ]] && command -v cargo-xwin >/dev/null 2>&1; then
    cargo xwin build --manifest-path "$RUST_DIR/Cargo.toml" --release --target x86_64-pc-windows-msvc
else
    cargo build --manifest-path "$RUST_DIR/Cargo.toml" --release --target "$TARGET"
fi

TARGET_DIR="${CARGO_TARGET_DIR:-$RUST_DIR/target}"
cp "$TARGET_DIR/$TARGET/release/godot_postgresql.dll" "$OUT_DIR/godot_postgresql.dll"

echo "==> Built: $OUT_DIR/godot_postgresql.dll"
ls -lh "$OUT_DIR/godot_postgresql.dll"
