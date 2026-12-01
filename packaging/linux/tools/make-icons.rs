// SPDX-License-Identifier: AGPL-3.0-or-later
//! Writes the placeholder tray icon of wren-core (design 2.2) as PNG files for the hicolor icon
//! theme (design 7.3): `<out>/hicolor/<N>x<N>/apps/wren.png`. Built and run by
//! packaging/linux/inside/build-binary.sh with rustc alone, so no crate is added.
//!
//! The PNG files are uncompressed (deflate stored blocks), so the bytes depend only on the picture.

#[allow(dead_code)]
#[path = "../../../crates/wren-core/src/art.rs"]
mod art;

use std::fs;
use std::path::Path;
use std::process::ExitCode;

/// The hicolor sizes the package ships (design 7.3).
const SIZES: [u32; 8] = [16, 22, 24, 32, 48, 64, 128, 256];

fn main() -> ExitCode {
    let Some(out) = std::env::args_os().nth(1) else {
        eprintln!("usage: make-icons <output folder>");
        return ExitCode::from(2);
    };
    match write_all(Path::new(&out)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("make-icons: {error}");
            ExitCode::FAILURE
        }
    }
}

fn write_all(out: &Path) -> Result<(), String> {
    for side in SIZES {
        let pixels = art::mark(side, art::Style::Colour)
            .ok_or_else(|| format!("no picture of {side} pixels"))?;
        let dir = out.join(format!("hicolor/{side}x{side}/apps"));
        fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
        let png = encode_png(side, &pixels);
        fs::write(dir.join("wren.png"), png).map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// A PNG file of `side` by `side` RGBA pixels, 8 bits per channel, no interlace.
fn encode_png(side: u32, rgba: &[u8]) -> Vec<u8> {
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut header = Vec::new();
    header.extend_from_slice(&side.to_be_bytes());
    header.extend_from_slice(&side.to_be_bytes());
    header.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut png, b"IHDR", &header);

    // Each row starts with filter type 0 (none).
    let row = usize::try_from(side).unwrap_or(0) * 4;
    let mut raw = Vec::with_capacity(rgba.len() + rgba.len() / row.max(1) + 1);
    for line in rgba.chunks(row.max(1)) {
        raw.push(0);
        raw.extend_from_slice(line);
    }
    chunk(&mut png, b"IDAT", &zlib_stored(&raw));
    chunk(&mut png, b"IEND", &[]);
    png
}

fn chunk(png: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    let length = u32::try_from(data.len()).unwrap_or(u32::MAX);
    png.extend_from_slice(&length.to_be_bytes());
    let start = png.len();
    png.extend_from_slice(kind);
    png.extend_from_slice(data);
    let crc = crc32(&png[start..]);
    png.extend_from_slice(&crc.to_be_bytes());
}

/// A zlib stream of stored (uncompressed) deflate blocks.
fn zlib_stored(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let mut blocks = data.chunks(65_535).peekable();
    if blocks.peek().is_none() {
        out.extend_from_slice(&[1, 0, 0, 0xff, 0xff]);
    }
    while let Some(block) = blocks.next() {
        let last = u8::from(blocks.peek().is_none());
        let len = u16::try_from(block.len()).unwrap_or(u16::MAX);
        out.push(last);
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(block);
    }
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65_521;
    let (mut a, mut b) = (1_u32, 0_u32);
    for &byte in data {
        a = (a + u32::from(byte)) % MOD;
        b = (b + a) % MOD;
    }
    (b << 16) | a
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffff_u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}
