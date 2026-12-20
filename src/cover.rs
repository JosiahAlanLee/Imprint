//! Cover art for the site and for plyr.fm records. Re-encoded so that EXIF,
//! text chunks and other embedded metadata stay local, as for the audio.
use super::local;
use anyhow::{bail, ensure, Result};
use std::{fs, path::Path, process::Command};

/// `imageBlob` limit in the fm.plyr.track and fm.plyr.list lexicons.
pub const LIMIT: u64 = 10_000_000;

/// Staged filename and media type for a cover named in the manifest.
pub fn kind(name: &str) -> Result<(&'static str, &'static str)> {
    let ext = Path::new(name)
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    Ok(match ext.as_str() {
        "png" => ("cover.png", "image/png"),
        "jpg" | "jpeg" => ("cover.jpg", "image/jpeg"),
        _ => bail!("cover must be a PNG or JPEG file: {name}"),
    })
}

/// Write a metadata-free copy of `name` into `site` and return its filename.
pub fn encode(dir: &Path, name: &str, site: &Path) -> Result<&'static str> {
    let (file, _) = kind(name)?;
    drop(local(dir, name)?);
    let mut cmd = Command::new("ffmpeg");
    cmd.args([
        "-nostdin",
        "-v",
        "error",
        "-xerror",
        "-protocol_whitelist",
        "file",
        "-i",
    ])
    .arg(dir.join(name).canonicalize()?)
    .args([
        "-map",
        "0:v:0",
        "-frames:v",
        "1",
        "-map_metadata",
        "-1",
        "-map_metadata:s:v",
        "-1",
    ]);
    if file.ends_with("jpg") {
        // Metadata stripping alone leaves FFmpeg's encoder-version COM segment.
        cmd.args(["-flags:v", "+bitexact", "-q:v", "2"]);
    }
    cmd.args(["-update", "1"])
        .arg(site.canonicalize()?.join(file));
    ensure!(cmd.status()?.success(), "could not read cover {name}");
    let bytes = fs::read(site.join(file))?;
    ensure!(
        (1..=LIMIT).contains(&(bytes.len() as u64)),
        "cover exceeds 10 MB after re-encoding, use a smaller image"
    );
    ensure!(
        clean(&bytes),
        "re-encoded cover still carries metadata, refusing to stage it"
    );
    Ok(file)
}

/// True when a PNG or JPEG holds no metadata beyond the colour information
/// decoders need. The parser is deliberately fail-closed: unknown structures,
/// trailing bytes and truncated input are rejected.
fn clean(bytes: &[u8]) -> bool {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        clean_png(bytes)
    } else if bytes.starts_with(&[0xff, 0xd8]) {
        clean_jpeg(bytes)
    } else {
        false
    }
}

fn clean_png(bytes: &[u8]) -> bool {
    let Some(mut rest) = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n") else {
        return false;
    };
    let mut first = true;
    let mut seen_idat = false;
    loop {
        if rest.len() < 12 {
            return false;
        }
        let len = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
        let Some(kind) = rest.get(4..8) else {
            return false;
        };
        let Some(next) = len.checked_add(12).and_then(|n| rest.get(n..)) else {
            return false;
        };
        if first {
            if kind != b"IHDR" || len != 13 {
                return false;
            }
            first = false;
        } else if kind == b"IHDR" {
            return false;
        }
        match kind {
            b"IHDR" => {}
            b"IDAT" => seen_idat = true,
            b"IEND" => return len == 0 && seen_idat && next.is_empty(),
            // Image structure and colour information, not text metadata.
            b"PLTE" | b"pHYs" | b"iCCP" | b"gAMA" | b"cHRM" | b"sRGB" | b"sBIT" | b"bKGD"
            | b"tRNS" | b"hIST" | b"acTL" | b"fcTL" | b"fdAT" => {}
            // This includes EXIF, text, timestamps and unknown ancillary chunks.
            _ => return false,
        }
        rest = next;
    }
}

fn jpeg_u16(bytes: &[u8], at: usize) -> Option<usize> {
    let end = at.checked_add(2)?;
    let raw = bytes.get(at..end)?;
    Some(u16::from_be_bytes([raw[0], raw[1]]) as usize)
}

/// Read a marker, including any fill bytes, and leave the cursor after it.
fn jpeg_marker(bytes: &[u8], pos: &mut usize) -> Option<u8> {
    if bytes.get(*pos)? != &0xff {
        return None;
    }
    while bytes.get(*pos) == Some(&0xff) {
        *pos = (*pos).checked_add(1)?;
    }
    let marker = *bytes.get(*pos)?;
    *pos = (*pos).checked_add(1)?;
    if marker == 0x00 {
        None
    } else {
        Some(marker)
    }
}

/// Skip entropy-coded scan data and return the next real marker's prefix.
fn jpeg_scan_end(bytes: &[u8], mut pos: usize) -> Option<usize> {
    while pos < bytes.len() {
        if bytes[pos] != 0xff {
            pos += 1;
            continue;
        }
        let marker_start = pos;
        while pos < bytes.len() && bytes[pos] == 0xff {
            pos += 1;
        }
        let marker = *bytes.get(pos)?;
        match marker {
            // Stuffed data byte or restart marker: both belong to the scan.
            0x00 | 0xd0..=0xd7 => pos += 1,
            _ => return Some(marker_start),
        }
    }
    None
}

fn clean_jpeg(bytes: &[u8]) -> bool {
    let mut pos = 2usize; // SOI was checked by `clean`.
    let mut scans = 0usize;
    let mut saw_eoi = false;
    while pos < bytes.len() {
        let Some(marker) = jpeg_marker(bytes, &mut pos) else {
            return false;
        };
        match marker {
            0xd9 => {
                saw_eoi = true;
                break;
            }
            // A second SOI is not a valid cover structure.
            0xd8 => return false,
            // Restart markers are only valid inside scan data, which is skipped.
            0xd0..=0xd7 => return false,
            0x01 => {}
            0xda => {
                let Some(len) = jpeg_u16(bytes, pos) else {
                    return false;
                };
                if len < 2 {
                    return false;
                }
                let Some(end) = pos.checked_add(len) else {
                    return false;
                };
                if end > bytes.len() {
                    return false;
                }
                pos = end;
                scans += 1;
                let Some(next) = jpeg_scan_end(bytes, pos) else {
                    return false;
                };
                pos = next;
            }
            _ => {
                let Some(len) = jpeg_u16(bytes, pos) else {
                    return false;
                };
                if len < 2 {
                    return false;
                }
                let Some(end) = pos.checked_add(len) else {
                    return false;
                };
                if end > bytes.len() {
                    return false;
                }
                match marker {
                    // JFIF, ICC profile and Adobe colour transform.
                    0xe0 | 0xe2 | 0xee => {}
                    // EXIF/XMP, other application segments and comments.
                    0xe1..=0xef | 0xfe => return false,
                    // Frame, table and coding markers needed by JPEG images.
                    0xc0..=0xc3
                    | 0xc5..=0xc7
                    | 0xc9..=0xcb
                    | 0xcd..=0xcf
                    | 0xc4
                    | 0xcc
                    | 0xdb
                    | 0xdc
                    | 0xdd
                    | 0xde => {}
                    _ => return false,
                }
                pos = end;
            }
        }
    }
    saw_eoi && scans > 0 && pos == bytes.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(chunks: &[&[u8; 4]]) -> Vec<u8> {
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        for kind in chunks {
            let data_len = if *kind == b"IHDR" {
                13
            } else if *kind == b"IEND" {
                0
            } else {
                2
            };
            out.extend_from_slice(&(data_len as u32).to_be_bytes());
            out.extend_from_slice(*kind);
            out.extend(std::iter::repeat(b'x').take(data_len));
            out.extend_from_slice(b"CRC!");
        }
        out
    }

    fn jpeg_with_suffix(markers: &[u8], suffix: &[u8]) -> Vec<u8> {
        let mut out = vec![0xff, 0xd8];
        for marker in markers {
            out.extend_from_slice(&[0xff, *marker, 0, 4, b'x', b'x']);
        }
        out.extend_from_slice(suffix);
        out
    }

    fn jpeg(markers: &[u8]) -> Vec<u8> {
        jpeg_with_suffix(markers, &[0xff, 0xd9])
    }

    #[test]
    fn names() {
        assert_eq!(kind("Front.PNG").unwrap(), ("cover.png", "image/png"));
        assert_eq!(kind("a.jpeg").unwrap(), ("cover.jpg", "image/jpeg"));
        for bad in ["cover.webp", "cover", "png"] {
            assert!(kind(bad).is_err());
        }
    }

    #[test]
    fn metadata_is_detected() {
        assert!(clean(&png(&[b"IHDR", b"pHYs", b"iCCP", b"IDAT", b"IEND"])));
        for kind in [
            b"eXIf", b"tEXt", b"iTXt", b"zTXt", b"tIME", b"sPLT", b"ruSt",
        ] {
            assert!(!clean(&png(&[b"IHDR", kind, b"IDAT", b"IEND"])));
        }
        // Truncated before IEND, trailing data, or not an image at all.
        assert!(!clean(&png(&[b"IHDR", b"IDAT"])));
        let mut trailing_png = png(&[b"IHDR", b"IDAT", b"IEND"]);
        trailing_png.push(0);
        assert!(!clean(&trailing_png));
        assert!(!clean(b"GIF89a"));

        // JFIF, ICC, Adobe, quantization table, then one scan and EOI.
        assert!(clean(&jpeg(&[0xe0, 0xe2, 0xee, 0xdb, 0xda])));
        // Comments and every non-colour APP segment are rejected.
        assert!(!clean(&jpeg(&[0xe0, 0xe2, 0xee, 0xdb, 0xfe, 0xda])));
        for app in [0xe1, 0xe3, 0xed, 0xef] {
            assert!(!clean(&jpeg(&[0xe0, app, 0xda])));
        }
        // Metadata after the first scan is checked too.
        assert!(!clean(&jpeg_with_suffix(
            &[0xe0, 0xdb, 0xda],
            &[0xff, 0xe1, 0, 4, b'x', b'x', 0xff, 0xd9],
        )));
        assert!(!clean(&jpeg_with_suffix(
            &[0xe0, 0xdb, 0xda],
            &[0xff, 0xd9, 0]
        )));
        assert!(!clean(&jpeg_with_suffix(&[0xe0, 0xdb, 0xda], &[])));
        assert!(!clean(&jpeg(&[0xe0, 0xdb])));

        // Progressive scans, stuffed bytes and restart markers remain valid,
        // but the parser follows every scan instead of stopping at the first.
        assert!(clean(&jpeg_with_suffix(
            &[0xe0, 0xdb, 0xda],
            &[
                0x11, 0xff, 0x00, 0x22, 0xff, 0xd0, 0x33, 0xff, 0xc4, 0, 4, b'x', b'x', 0xff, 0xda,
                0, 4, b'x', b'x', 0x44, 0xff, 0xd9,
            ],
        )));
    }
}
