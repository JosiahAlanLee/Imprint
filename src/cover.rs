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
        cmd.args(["-q:v", "2"]);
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

/// True when a PNG or JPEG holds no EXIF, text, timestamp or application
/// segments apart from the colour information decoders need. Checks the
/// encoder's output, so a future FFmpeg that keeps metadata fails closed.
fn clean(bytes: &[u8]) -> bool {
    if let Some(mut rest) = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n") {
        // Chunk: length, type, data, CRC.
        while rest.len() >= 12 {
            let len = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
            match &rest[4..8] {
                b"eXIf" | b"tEXt" | b"iTXt" | b"zTXt" | b"tIME" => return false,
                b"IEND" => return true,
                _ => {}
            }
            let Some(next) = len.checked_add(12).and_then(|n| rest.get(n..)) else {
                return false;
            };
            rest = next;
        }
        false
    } else if let Some(mut rest) = bytes.strip_prefix(&[0xff, 0xd8]) {
        // Segment: 0xFF, marker, big-endian length that includes itself.
        while rest.len() >= 4 && rest[0] == 0xff {
            match rest[1] {
                // Start of scan. Metadata segments come before it.
                0xda => return true,
                // APP0 JFIF, APP2 ICC profile and APP14 Adobe colour transform.
                0xe0 | 0xe2 | 0xee => {}
                // Every other APPn, including APP1 EXIF/XMP and APP13 IPTC.
                0xe1..=0xef => return false,
                _ => {}
            }
            let len = u16::from_be_bytes([rest[2], rest[3]]) as usize;
            let Some(next) = rest.get(len + 2..) else {
                return false;
            };
            rest = next;
        }
        false
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(chunks: &[&[u8; 4]]) -> Vec<u8> {
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        for kind in chunks {
            out.extend_from_slice(&2u32.to_be_bytes());
            out.extend_from_slice(*kind);
            out.extend_from_slice(b"xxCRC!");
        }
        out
    }
    fn jpeg(markers: &[u8]) -> Vec<u8> {
        let mut out = vec![0xff, 0xd8];
        for marker in markers {
            out.extend_from_slice(&[0xff, *marker, 0, 4, b'x', b'x']);
        }
        out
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
        for kind in [b"eXIf", b"tEXt", b"iTXt", b"zTXt", b"tIME"] {
            assert!(!clean(&png(&[b"IHDR", kind, b"IDAT", b"IEND"])));
        }
        // Truncated before IEND, or not an image at all.
        assert!(!clean(&png(&[b"IHDR", b"IDAT"])));
        assert!(!clean(b"GIF89a"));

        // JFIF, ICC, Adobe, quantization table, comment, then start of scan.
        assert!(clean(&jpeg(&[0xe0, 0xe2, 0xee, 0xdb, 0xfe, 0xda])));
        for app in [0xe1, 0xe3, 0xed, 0xef] {
            assert!(!clean(&jpeg(&[0xe0, app, 0xda])));
        }
        assert!(!clean(&jpeg(&[0xe0, 0xdb])));
    }
}
