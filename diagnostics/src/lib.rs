//! Streaming integrity checks for local assets and AT Protocol raw blobs.
//! No audio, filesystem layout, account or HTTP dependencies.
use data_encoding::BASE32_NOPAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{self, Read};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fingerprint {
    pub bytes: u64,
    pub sha256: String,
    pub cid: String,
}

pub fn inspect(mut reader: impl Read) -> io::Result<Fingerprint> {
    let mut hash = Sha256::new();
    let bytes = io::copy(&mut reader, &mut hash)?;
    Ok(fingerprint(hash, bytes))
}

/// Incremental verification for chunked transports.
pub struct StreamCheck<'a> {
    expected: &'a Fingerprint,
    hash: Sha256,
    bytes: u64,
}
impl<'a> StreamCheck<'a> {
    pub fn new(expected: &'a Fingerprint) -> Self {
        Self {
            expected,
            hash: Sha256::new(),
            bytes: 0,
        }
    }
    pub fn update(&mut self, chunk: &[u8]) -> io::Result<()> {
        if chunk.len() as u64 > self.expected.bytes - self.bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "blob exceeds declared length",
            ));
        }
        self.hash.update(chunk);
        self.bytes += chunk.len() as u64;
        Ok(())
    }
    pub fn finish(self) -> io::Result<()> {
        self.expected.compare(fingerprint(self.hash, self.bytes))
    }
}

fn fingerprint(hash: Sha256, bytes: u64) -> Fingerprint {
    let digest = hash.finalize();
    // CIDv1, raw codec, sha2-256 multihash, 32-byte digest.
    let mut raw = vec![1, 0x55, 0x12, 32];
    raw.extend_from_slice(&digest);
    Fingerprint {
        bytes,
        sha256: format!("{digest:x}"),
        cid: format!("b{}", BASE32_NOPAD.encode(&raw).to_ascii_lowercase()),
    }
}

impl Fingerprint {
    /// Read at most one byte past the expected length, even for an unbounded response.
    pub fn verify(&self, reader: impl Read) -> io::Result<()> {
        let actual = inspect(reader.take(self.bytes.saturating_add(1)))?;
        self.compare(actual)
    }
    fn compare(&self, actual: Fingerprint) -> io::Result<()> {
        if self != &actual {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "expected {} ({} bytes), observed {} ({} bytes checked)",
                    self.cid, self.bytes, actual.cid, actual.bytes
                ),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn empty_blob() {
        let f = inspect(io::empty()).unwrap();
        assert_eq!(
            f.cid,
            "bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku"
        );
    }
    #[test]
    fn corruption() {
        let f = inspect(&b"abc"[..]).unwrap();
        f.verify(&b"abc"[..]).unwrap();
        for b in ["ab", "abb", "abcd"] {
            assert!(f.verify(b.as_bytes()).is_err());
        }
        assert!(f.verify(io::repeat(0)).is_err());
    }
}
