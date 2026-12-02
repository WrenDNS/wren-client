// SPDX-License-Identifier: AGPL-3.0-or-later
//! Writes `Wren.icns` for the app bundle (design 7.2) from the PNG files that
//! packaging/linux/tools/make-icons.rs writes. It needs rustc alone and no OS tool, so the bytes
//! depend only on the pictures.
//!
//! Usage: make-icns <icons folder> <output file>
//!
//! The icons folder holds `hicolor/<N>x<N>/apps/wren.png` for N = 16, 32, 64, 128 and 256. The
//! output starts with `icns` and a big-endian total length. Each entry is a four-character type,
//! a big-endian length that counts its own eight-byte header, and the PNG bytes.

use std::fs;
use std::path::Path;
use std::process::ExitCode;

/// The entries in the order they are written: the type and the side of the PNG it holds.
const ENTRIES: [(&[u8; 4], u32); 7] = [
    (b"icp4", 16),
    (b"icp5", 32),
    (b"ic11", 32),
    (b"ic12", 64),
    (b"ic07", 128),
    (b"ic13", 256),
    (b"ic08", 256),
];

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().collect();
    if args.len() != 3 {
        eprintln!("usage: make-icns <icons folder> <output file>");
        return ExitCode::from(2);
    }
    match write_icns(Path::new(&args[1]), Path::new(&args[2])) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("make-icns: {error}");
            ExitCode::FAILURE
        }
    }
}

fn write_icns(icons: &Path, out: &Path) -> Result<(), String> {
    let mut body = Vec::new();
    for (kind, side) in ENTRIES {
        let path = icons.join(format!("hicolor/{side}x{side}/apps/wren.png"));
        let png = fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        check_png(&png, side).map_err(|error| format!("{}: {error}", path.display()))?;
        let length =
            u32::try_from(png.len() + 8).map_err(|_| "a picture is too large".to_string())?;
        body.extend_from_slice(kind);
        body.extend_from_slice(&length.to_be_bytes());
        body.extend_from_slice(&png);
    }
    let total = u32::try_from(body.len() + 8).map_err(|_| "the icon is too large".to_string())?;
    let mut file = b"icns".to_vec();
    file.extend_from_slice(&total.to_be_bytes());
    file.extend_from_slice(&body);
    fs::write(out, file).map_err(|error| format!("{}: {error}", out.display()))
}

/// Checks that `png` is a PNG file of `side` by `side` pixels.
fn check_png(png: &[u8], side: u32) -> Result<(), String> {
    if png.len() < 24 || !png.starts_with(b"\x89PNG\r\n\x1a\n") || &png[12..16] != b"IHDR" {
        return Err("not a PNG file".to_string());
    }
    let width = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
    let height = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
    if width != side || height != side {
        return Err(format!(
            "expected {side} by {side} pixels, found {width} by {height}"
        ));
    }
    Ok(())
}
