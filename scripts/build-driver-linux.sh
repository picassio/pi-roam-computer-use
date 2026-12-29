#!/bin/sh
# Builds pi-phone's Linux driver for this machine's architecture: driver-linux/bin/computer-use-driver-linux-x64 or -arm64,
# one static file (musl) that needs nothing installed, and its SHA-256 beside it.
#
#   scripts/build-driver-linux.sh
set -eu
cd "$(dirname "$0")/../driver-linux"
case "$(uname -m)" in
x86_64) arch=x64 target=x86_64-unknown-linux-musl ;;
aarch64 | arm64) arch=arm64 target=aarch64-unknown-linux-musl ;;
*)
	echo "build-driver-linux.sh: no Linux driver for $(uname -m)" >&2
	exit 1
	;;
esac
cargo build --release --locked --target "$target"
name="computer-use-driver-linux-$arch"
mkdir -p bin
cp "target/$target/release/computer-use" "bin/$name"
cd bin
sha256sum "$name" >"$name.sha256"
cat "$name.sha256"
