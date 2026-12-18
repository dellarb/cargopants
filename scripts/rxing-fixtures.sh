#!/usr/bin/env bash
# Draw the rxing extension's test fixtures with rxing's own encoders (Aztec, Data Matrix,
# PDF 417, Code 93, Codabar and UPC-E — the formats no lightweight fixture-side generator can
# draw) into tests/fixtures/rxing/generate.sh's `--rxing` binary. Build-time test tooling only:
# it is never part of the image or the extension bundle.
#
# Usage: scripts/rxing-fixtures.sh   (writes build/tools/rxgen/rxgen, prints its path)
set -euo pipefail
cd "$(dirname "$0")/.."
image="platform-rust-ci:1.90"
[ -n "$(docker images -q "$image")" ] || docker build -q -t "$image" -f scripts/rust.Dockerfile scripts >&2
mkdir -p build/tools/rxgen/src
cat > build/tools/rxgen/Cargo.toml <<'EOF'
[package]
name = "rxgen"
version = "0.1.0"
edition = "2024"
publish = false

[dependencies]
# The same pinned rxing release and features as the worker (extensions/rxing/Cargo.toml),
# plus the encoders; the image decoder is needed to write the PNG.
rxing = { version = "=0.9.4", default-features = false, features = ["decoders", "qrcode", "datamatrix", "aztec", "pdf417", "oned", "multi_barcode_readers", "encoding_rs", "encoders", "image"] }
image = { version = "=0.25.8", default-features = false, features = ["png"] }
EOF
cat > build/tools/rxgen/src/main.rs <<'EOF'
// rxgen <FORMAT> <text> <out.png> [width] [height]: draw one symbol with rxing's encoder.
use rxing::*;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 4 {
        eprintln!("usage: rxgen <FORMAT> <text> <out.png> [width] [height]");
        std::process::exit(2);
    }
    let fmt: BarcodeFormat = a[1].as_str().into();
    let w: i32 = a.get(4).map(|s| s.parse().unwrap()).unwrap_or(0);
    let h: i32 = a.get(5).map(|s| s.parse().unwrap()).unwrap_or(0);
    let mut hints = EncodeHints::default();
    hints.Margin = Some("20".to_string());
    match MultiFormatWriter::default().encode_with_hints(&a[2], &fmt, w, h, &hints) {
        Ok(m) => {
            let (mw, mh) = (m.getWidth(), m.getHeight());
            let mut img = image::GrayImage::new(mw, mh);
            for y in 0..mh {
                for x in 0..mw {
                    img.put_pixel(x, y, image::Luma([if m.get(x, y) { 0 } else { 255 }]));
                }
            }
            img.save(&a[3]).expect("write png");
        }
        Err(e) => {
            eprintln!("{}: {e:?}", a[1]);
            std::process::exit(1);
        }
    }
}
EOF
docker run --rm --user "$(id -u):$(id -g)" -e CARGO_HOME=/work/target/cargo-home -e CARGO_TARGET_DIR=/work/target/rxgen-ci -e HOME=/tmp \
  -v "$PWD:/work" -w /work/build/tools/rxgen "$image" cargo build --release 2>&1 | tail -3 >&2
echo "$PWD/target/rxgen-ci/release/rxgen"
