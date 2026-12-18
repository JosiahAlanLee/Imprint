//! Read-only check against an explicitly selected public PDS.
use anyhow::{ensure, Context, Result};
use imprint_diagnostics::inspect;
use std::{
    fs::File,
    process::{Command, Stdio},
};

pub fn check(file: &str, host: &str, did: &str) -> Result<()> {
    ensure!(
        !host.is_empty()
            && host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".-".contains(&c)),
        "expected PDS hostname only"
    );
    ensure!(
        did.starts_with("did:") && !did.contains('\0'),
        "expected account DID"
    );
    let fingerprint = inspect(File::open(file)?)?;
    let mut child = Command::new("curl")
        .args([
            "-q",
            "--silent",
            "--show-error",
            "--fail",
            "--max-time",
            "300",
            "--get",
            "--data-urlencode",
            &format!("did={did}"),
            "--data-urlencode",
            &format!("cid={}", fingerprint.cid),
            "--write-out",
            "%{stderr}HTTP %{response_code}",
            &format!("https://{host}/xrpc/com.atproto.sync.getBlob"),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("launch curl")?;
    let result = fingerprint.verify(child.stdout.take().unwrap());
    let response = child.wait_with_output()?;
    let status = String::from_utf8_lossy(&response.stderr);
    ensure!(
        response.status.success() && status.trim_end().ends_with("HTTP 200"),
        "blob request failed: {status}"
    );
    result.context("PDS returned different bytes")?;
    println!(
        "Verified {} bytes at {host} for {did}: {}",
        fingerprint.bytes, fingerprint.cid
    );
    Ok(())
}
