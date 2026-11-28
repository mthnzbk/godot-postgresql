#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
RUST_DIR="$ROOT_DIR/rust"
OUT_DIR="$ROOT_DIR/addons/godot_postgresql/bin/linux"

mkdir -p "$OUT_DIR"

echo "==> Building GodotPostgreSQL for Linux x86_64 (release)..."
cargo build --manifest-path "$RUST_DIR/Cargo.toml" --release --target x86_64-unknown-linux-gnu

TARGET_DIR="${CARGO_TARGET_DIR:-$RUST_DIR/target}"
cp "$TARGET_DIR/x86_64-unknown-linux-gnu/release/libgodot_postgresql.so" "$OUT_DIR/libgodot_postgresql.so"

echo "==> Built: $OUT_DIR/libgodot_postgresql.so"
ls -lh "$OUT_DIR/libgodot_postgresql.so"
