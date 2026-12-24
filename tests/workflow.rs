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
/// Run with --json and return the events, one per line of standard output.
fn events(dir: &Path, args: &[&str], ok: bool) -> Vec<Value> {
    let out = Command::new(env!("CARGO_BIN_EXE_imprint"))
        .current_dir(dir)
        .arg("--json")
        .args(args)
        .output()
        .unwrap();
    assert_eq!(out.status.success(), ok, "{args:?}");
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}
fn cache_status(events: &[Value]) -> &str {
    events
        .iter()
        .find(|event| event["event"] == "exported")
        .and_then(|event| event["cache"].as_str())
        .unwrap()
}

fn album() -> tempfile::TempDir {
    let dir = masters();
    run(dir.path(), &["import", "masters"], true);
    dir
}
fn masters() -> tempfile::TempDir {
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
fn export_cache_is_validated_and_can_be_bypassed() {
    let tmp = album();
    let dir = tmp.path();
    let first = events(dir, &["export", "masters", "site-one"], true);
    assert_eq!(cache_status(&first), "miss");
    let exports = dir.join("masters/.imprint-cache/exports");
    let entries: Vec<_> = fs::read_dir(&exports).unwrap().collect();
    assert_eq!(entries.len(), 1);
    let entry = entries[0].as_ref().unwrap().path();
    assert!(entry.join("cache.json").is_file());

    let second = events(dir, &["export", "masters", "site-two"], true);
    assert_eq!(cache_status(&second), "hit");
    for file in ["01.mp3", "02.mp3", "index.html", "checksums.json"] {
        let first_file = fs::read(dir.join("site-one").join(file)).unwrap();
        let second_file = fs::read(dir.join("site-two").join(file)).unwrap();
        assert_eq!(first_file, second_file);
    }

    // Changed cached bytes are discarded, not copied into the new site.
    fs::write(entry.join("01.mp3"), "corrupt").unwrap();
    let third = events(dir, &["export", "masters", "site-three"], true);
    assert!(third.iter().any(|e| e["event"] == "cache-invalid"));
    assert_eq!(cache_status(&third), "miss");
    run(dir, &["audit", "site-three"], true);

    let bypass = events(dir, &["export", "masters", "site-four", "--no-cache"], true);
    assert_eq!(cache_status(&bypass), "bypass");
}

#[test]
fn export_cache_key_changes_with_metadata_and_supports_custom_root() {
    let tmp = album();
    let dir = tmp.path();
    let first = events(
        dir,
        &["export", "masters", "site-one", "--cache", "shared-cache"],
        true,
    );
    assert_eq!(cache_status(&first), "miss");
    assert!(dir.join("shared-cache/exports").is_dir());
    assert!(!dir.join("masters/.imprint-cache").exists());

    let manifest = dir.join("masters/imprint.json");
    let mut data: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    data["title"] = "A different title".into();
    fs::write(manifest, serde_json::to_vec(&data).unwrap()).unwrap();
    let second = events(
        dir,
        &["export", "masters", "site-two", "--cache", "shared-cache"],
        true,
    );
    assert_eq!(cache_status(&second), "miss");
    assert_eq!(
        fs::read_dir(dir.join("shared-cache/exports"))
            .unwrap()
            .count(),
        2
    );
    let html = fs::read_to_string(dir.join("site-two/index.html")).unwrap();
    assert!(html.contains("A different title"));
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

/// A PNG with a text chunk, as a camera or editor would leave one.
fn tagged_png(dir: &Path, name: &str) {
    assert!(Command::new("ffmpeg")
        .current_dir(dir)
        .args(["-v", "error", "-f", "lavfi", "-i", "color=c=red:s=64x64"])
        .args(["-frames:v", "1", "-update", "1", "plain.png"])
        .status()
        .unwrap()
        .success());
    let plain = fs::read(dir.join("plain.png")).unwrap();
    let mut chunk = b"tEXtComment\0secret-cover-tag".to_vec();
    let mut crc = !0u32;
    for byte in &chunk {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
        }
    }
    let length = (chunk.len() as u32 - 4).to_be_bytes();
    chunk.extend_from_slice(&(!crc).to_be_bytes());
    // Signature (8 bytes) and IHDR chunk (25 bytes) come first.
    let mut out = plain[..33].to_vec();
    out.extend_from_slice(&length);
    out.extend_from_slice(&chunk);
    out.extend_from_slice(&plain[33..]);
    fs::write(dir.join(name), out).unwrap();
    fs::remove_file(dir.join("plain.png")).unwrap();
}

#[test]
fn cover_tags_and_descriptions() {
    let tmp = album();
    let dir = tmp.path();
    let did = "did:plc:abcdefghijklmnopqrstuvwx";
    let manifest = dir.join("masters/imprint.json");
    tagged_png(&dir.join("masters"), "front.png");
    assert!(
        String::from_utf8_lossy(&fs::read(dir.join("masters/front.png")).unwrap())
            .contains("secret-cover-tag")
    );
    let mut data: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    // Import writes the new fields empty, ready to edit.
    assert_eq!(data["cover"], "");
    assert_eq!(data["tracks"][0]["tags"], serde_json::json!([]));
    data["cover"] = "front.png".into();
    data["tags"] = serde_json::json!(["Ambient", "test"]);
    data["tracks"][0]["description"] = "Line one\nLine <two>".into();
    data["tracks"][1]["tags"] = serde_json::json!(["solo"]);
    let edited = serde_json::to_vec(&data).unwrap();
    fs::write(&manifest, &edited).unwrap();

    run(dir, &["plan", "masters", did, "staged"], true);
    run(dir, &["audit", "staged/site"], true);
    let site = dir.join("staged/site");
    assert_eq!(fs::read_dir(&site).unwrap().count(), 5);
    let cover = fs::read(site.join("cover.png")).unwrap();
    assert!(!String::from_utf8_lossy(&cover).contains("secret-cover-tag"));
    let html = fs::read_to_string(site.join("index.html")).unwrap();
    assert!(html.contains("<img src=\"cover.png\" alt=\"Cover art\">"));
    assert!(html.contains("<p>Line one\nLine &lt;two&gt;</p>"));

    let bytes = fs::read(dir.join("staged/publication.json")).unwrap();
    let plan: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(plan["cover"]["file"], "cover.png");
    assert_eq!(plan["cover"]["mime"], "image/png");
    assert_eq!(plan["cover"]["image"]["bytes"], cover.len());
    assert_eq!(plan["tracks"][0]["description"], "Line one\nLine <two>");
    // A track with no tags of its own inherits the release tags.
    assert_eq!(plan["tracks"][0]["tags"], data["tags"]);
    assert_eq!(plan["tracks"][1]["tags"], serde_json::json!(["solo"]));
    assert!(plan["tracks"][1].get("description").is_none());

    // A changed cover is caught before sign-in, like changed audio.
    let hash = imprint_diagnostics::inspect(&bytes[..]).unwrap().sha256;
    fs::write(site.join("cover.png"), "changed").unwrap();
    run(dir, &["audit", "staged/site"], false);
    let out = Command::new(env!("CARGO_BIN_EXE_imprint"))
        .current_dir(dir)
        .args(["publish", "staged", "--public", &hash])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("expected"));

    // JPEG covers are staged as cover.jpg.
    assert!(Command::new("ffmpeg")
        .current_dir(dir)
        .args([
            "-v",
            "error",
            "-i",
            "masters/front.png",
            "masters/front.JPEG"
        ])
        .status()
        .unwrap()
        .success());
    data["cover"] = "front.JPEG".into();
    fs::write(&manifest, serde_json::to_vec(&data).unwrap()).unwrap();
    run(dir, &["export", "masters", "jpeg-site"], true);
    assert!(dir.join("jpeg-site/cover.jpg").is_file());
    run(dir, &["audit", "jpeg-site"], true);

    // Mistakes in the new fields are rejected before anything is encoded.
    let rejected = |change: &dyn Fn(&mut Value), expect: &str| {
        let mut bad: Value = serde_json::from_slice(&edited).unwrap();
        change(&mut bad);
        fs::write(&manifest, serde_json::to_vec(&bad).unwrap()).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_imprint"))
            .current_dir(dir)
            .args(["plan", "masters", did, "rejected"])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success() && stderr.contains(expect), "{stderr}");
        assert!(!String::from_utf8_lossy(&out.stdout).contains("Built site"));
        assert!(!dir.join("rejected").exists());
    };
    rejected(&|v| v["cover"] = "front.gif".into(), "PNG or JPEG");
    rejected(&|v| v["cover"] = "missing.png".into(), "imprint.json");
    rejected(&|v| v["cover"] = "../front.png".into(), "invalid filename");
    rejected(&|v| v["tags"] = serde_json::json!(vec!["t"; 21]), "20 tags");
    rejected(
        &|v| v["tracks"][1]["description"] = "a".repeat(5001).into(),
        "5000 bytes",
    );
}

#[test]
fn another_program_supplies_metadata_and_reads_events() {
    let tmp = masters();
    let p = tmp.path();
    let manifest = p.join("masters/imprint.json");
    // Mistyped fields, missing identities, duplicates and unknown files are
    // refused before anything is written.
    for bad in [
        r#"{"titel":"x"}"#,
        r#"{"tracks":[{},{},{}]}"#,
        r#"{"tracks":[{"file":"01.flac"},{"file":"01.flac"}]}"#,
        r#"{"tracks":[{"file":"missing.wav"}]}"#,
    ] {
        fs::write(p.join("bad.json"), bad).unwrap();
        let e = events(p, &["import", "masters", "--meta", "bad.json"], false);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0]["event"], "error");
        assert!(!manifest.exists());
    }
    fs::write(
        p.join("meta.json"),
        r#"{"title":"Deep Water","tags":["ambient"],"tracks":[{"file":"02.wav","title":"Two","description":"Second.","tags":["drone"]},{"file":"01.flac","title":"One"}]}"#,
    )
    .unwrap();
    let e = events(p, &["import", "masters", "--meta", "meta.json"], true);
    assert_eq!(e.len(), 1);
    assert_eq!(e[0]["event"], "imported");
    assert_eq!(e[0]["tracks"], 2);
    let m: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    assert_eq!(m["title"], "Deep Water");
    assert_eq!(m["tracks"][0]["file"], "01.flac");
    // The metadata listed 02.wav first; identity, not array position, wins.
    assert_eq!(m["tracks"][0]["title"], "One");
    // Fields the metadata leaves out keep what the files say.
    assert_eq!(m["artist"], "A & B");
    assert_eq!(m["tracks"][0]["artist"], "A & B");
    assert_eq!(m["tracks"][1]["description"], "Second.");
    // The manifest is still never replaced.
    events(p, &["import", "masters", "--meta", "meta.json"], false);

    let did = "did:plc:abcdefghijklmnopqrstuvwx";
    let e = events(p, &["plan", "masters", did, "staged"], true);
    let names: Vec<_> = e.iter().map(|v| v["event"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        ["encoded", "encoded", "audited", "exported", "planned"]
    );
    assert_eq!(e[1]["track"], 2);
    assert_eq!(e[1]["of"], 2);
    let planned = &e[4];
    let bytes = fs::read(p.join("staged/publication.json")).unwrap();
    assert_eq!(
        planned["sha256"],
        imprint_diagnostics::inspect(&bytes[..]).unwrap().sha256
    );
    assert_eq!(
        planned["publication"],
        serde_json::from_slice::<Value>(&bytes).unwrap()
    );
    assert_eq!(planned["publication"]["tracks"][0]["tags"][0], "ambient");
    assert_eq!(planned["publication"]["tracks"][1]["tags"][0], "drone");

    // A failure is one error event and a failing exit status, before any network use.
    let e = events(p, &["publish", "staged", "--public", "wrong-digest"], false);
    assert_eq!(e.len(), 1);
    assert_eq!(e[0]["event"], "error");
    assert!(e[0]["message"].as_str().unwrap().contains("digest"));
}

#[test]
fn parallel_encoding_keeps_track_order_and_stops_on_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    fs::create_dir(p.join("masters")).unwrap();
    // The first track takes far longer to encode than the rest, so with more
    // than one core the others finish before it.
    for i in 1..=12 {
        let seconds = if i == 1 { 90 } else { 1 };
        assert!(Command::new("ffmpeg")
            .current_dir(p)
            .args(["-v", "error", "-f", "lavfi", "-i"])
            .arg(format!(
                "sine=frequency={}:duration={seconds}",
                200 + i * 20
            ))
            .arg(format!("masters/{i:02}.wav"))
            .status()
            .unwrap()
            .success());
    }
    run(p, &["import", "masters"], true);
    let e = events(p, &["export", "masters", "site", "--no-cache"], true);
    let order: Vec<_> = e
        .iter()
        .filter(|v| v["event"] == "encoded")
        .map(|v| v["track"].as_u64().unwrap())
        .collect();
    assert_eq!(order, (1..=12).collect::<Vec<_>>());
    let html = fs::read_to_string(p.join("site/index.html")).unwrap();
    assert!(html.find("src=\"01.mp3\"").unwrap() < html.find("src=\"02.mp3\"").unwrap());
    assert!(html.contains("<span>1:30</span>"));

    // A track whose length no longer matches fails the export, and nothing
    // is left at the destination or beside it.
    let manifest = p.join("masters/imprint.json");
    let mut data: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    data["tracks"][6]["seconds"] = 50.into();
    fs::write(&manifest, serde_json::to_vec(&data).unwrap()).unwrap();
    let e = events(p, &["export", "masters", "other", "--no-cache"], false);
    let message = e.last().unwrap()["message"].as_str().unwrap();
    assert!(
        message.contains("duration mismatch for 07.wav"),
        "{message}"
    );
    let mut left: Vec<_> = fs::read_dir(p)
        .unwrap()
        .map(|f| f.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    assert_eq!(left, ["masters", "site"]);
}
