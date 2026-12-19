use serde_json::Value;
use std::{fs, path::Path, process::Command};
fn run(dir: &Path, args: &[&str], ok: bool) {
    let out = Command::new(env!("CARGO_BIN_EXE_imprint"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        out.status.success(),
        ok,
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}
fn album() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("masters")).unwrap();
    for file in ["02.wav", "01.flac"] {
        assert!(Command::new("ffmpeg")
            .current_dir(dir.path())
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=duration=0.4",
                "-metadata",
                "album=Test <script>",
                "-metadata",
                "artist=A & B",
                "-metadata",
                "comment=secret-source-tag"
            ])
            .arg(format!("masters/{file}"))
            .status()
            .unwrap()
            .success());
    }
    run(dir.path(), &["import", "masters"], true);
    dir
}
#[test]
fn release_workflow() {
    let tmp = album();
    let p = tmp.path();
    let manifest = p.join("masters/imprint.json");
    let mut data: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    assert_eq!(data["tracks"][0]["file"], "01.flac");
    assert_eq!(data["title"], "Test <script>");
    data["catalogue_number"] = "TEST-001".into();
    fs::write(manifest, serde_json::to_vec(&data).unwrap()).unwrap();
    run(p, &["import", "masters"], false);
    run(p, &["verify", "masters"], true);
    run(p, &["export", "masters", "site"], true);
    run(p, &["export", "masters", "site"], false);
    let html = fs::read_to_string(p.join("site/index.html")).unwrap();
    for s in ["TEST-001", "Test &lt;script&gt;", "A &amp; B", "02.mp3"] {
        assert!(html.contains(s));
    }
    assert_eq!(fs::read_dir(p.join("site")).unwrap().count(), 4);
    let mp3 = p.join("site/01.mp3");
    assert!(!String::from_utf8_lossy(&fs::read(&mp3).unwrap()).contains("secret-source-tag"));
    run(p, &["audit", "site"], true);
    fs::write(mp3, "oops").unwrap();
    run(p, &["audit", "site"], false);
    fs::write(p.join("masters/02.wav"), "changed").unwrap();
    run(p, &["verify", "masters"], false);
    run(p, &["export", "masters", "other"], false);
    assert!(!p.join("other").exists());
}
#[test]
fn reject_parent_paths() {
    let tmp = album();
    let p = tmp.path();
    fs::rename(p.join("masters/01.flac"), p.join("01.flac")).unwrap();
    let m = p.join("masters/imprint.json");
    fs::write(
        &m,
        fs::read_to_string(&m)
            .unwrap()
            .replace("01.flac", "../01.flac"),
    )
    .unwrap();
    run(p, &["verify", "masters"], false);
}
#[test]
fn reject_invalid_audio() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("bad.wav"), "invalid").unwrap();
    run(tmp.path(), &["import", "."], false);
    assert!(!tmp.path().join("imprint.json").exists());
}

#[cfg(unix)]
#[test]
fn public_blob_readback() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    fs::write(p.join("source"), "abc").unwrap();
    let curl = p.join("curl");
    fs::write(
        &curl,
        r#"#!/bin/sh
case "$*" in
 *did=did:plc:test*cid=bafkrei*https://pds.example/xrpc/com.atproto.sync.getBlob) ;;
 *) exit 2 ;;
esac
printf '%s' "$DATA"
printf 'HTTP %s' "$STATUS" >&2
"#,
    )
    .unwrap();
    fs::set_permissions(curl, fs::Permissions::from_mode(0o700)).unwrap();
    for (data, status, ok) in [
        ("abc", "200", true),
        ("abc", "302", false),
        ("abd", "200", false),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_imprint"))
            .current_dir(p)
            .env("PATH", p)
            .env("DATA", data)
            .env("STATUS", status)
            .args(["check-blob", "source", "pds.example", "did:plc:test"])
            .output()
            .unwrap();
        assert_eq!(output.status.success(), ok, "{output:?}");
    }
}

#[test]
fn preview_is_offline_and_binds_public_bytes() {
    let tmp = album();
    let dir = tmp.path();
    let did = "did:plc:abcdefghijklmnopqrstuvwx";
    run(dir, &["plan", "masters", did, "staged"], true);
    run(dir, &["plan", "masters", did, "staged"], false);
    let bytes = fs::read(dir.join("staged/publication.json")).unwrap();
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["did"], did);
    assert_eq!(v["tracks"].as_array().unwrap().len(), 2);
    assert_ne!(v["tracks"][0]["key"], v["tracks"][1]["key"]);
    assert_eq!(v["tracks"][0]["artist"], "A & B");
    assert!(v["tracks"][0].get("master").is_none());
    run(dir, &["audit", "staged/site"], true);
    run(
        dir,
        &["publish", "staged", "--public", "wrong-digest"],
        false,
    );
    let hash = imprint_diagnostics::inspect(&bytes[..]).unwrap().sha256;
    fs::write(dir.join("staged/site/02.mp3"), "changed").unwrap();
    // A pasted digest may be upper case or carry a newline. Both reach the file check.
    for digest in [hash.clone(), format!("{}\n", hash.to_uppercase())] {
        let out = Command::new(env!("CARGO_BIN_EXE_imprint"))
            .current_dir(dir)
            .args(["publish", "staged", "--public", &digest])
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("expected"));
    }
}

#[test]
fn plan_rejects_metadata_before_encoding() {
    let tmp = album();
    let dir = tmp.path();
    let did = "did:plc:abcdefghijklmnopqrstuvwx";
    let manifest = dir.join("masters/imprint.json");
    let original = fs::read_to_string(&manifest).unwrap();
    let plan = |did: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_imprint"))
            .current_dir(dir)
            .args(["plan", "masters", did, "staged"])
            .output()
            .unwrap();
        assert!(!out.status.success());
        // Export prints this line once every track is encoded.
        assert!(!String::from_utf8_lossy(&out.stdout).contains("Built site"));
        assert!(!dir.join("staged").exists());
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    assert!(plan("alice.example.com").contains("DID"));
    fs::write(&manifest, original.replace("A & B", " ")).unwrap();
    let error = plan(did);
    assert!(error.contains("track 1") && error.contains("imprint.json"));
    let mut long: Value = serde_json::from_str(&original).unwrap();
    long["title"] = "a".repeat(65).into();
    fs::write(&manifest, serde_json::to_vec(&long).unwrap()).unwrap();
    assert!(plan(did).contains("64 graphemes"));
    // A track with no artist of its own inherits the release artist.
    let mut inherit: Value = serde_json::from_str(&original).unwrap();
    inherit["tracks"][0]["artist"] = "".into();
    fs::write(&manifest, serde_json::to_vec(&inherit).unwrap()).unwrap();
    run(dir, &["plan", "masters", did, "staged"], true);
}
