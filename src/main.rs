mod blob;
mod cover;
mod publish;
use anyhow::{bail, ensure, Context, Result};
use imprint_diagnostics::{inspect, Fingerprint};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashSet},
    env,
    fs::{self, File},
    io::Write,
    path::{Component, Path},
    process::Command,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
};

const HELP: &str =
    "imprint [--json] import ALBUM [--meta FILE] | verify ALBUM | export ALBUM NEW_SITE [--no-cache | --cache DIR] | audit SITE | inspect FILE | check-blob FILE PDS_HOST DID | plan ALBUM DID NEW_PLAN | publish PLAN --public SHA256 | verify-published PLAN HTTPS_PDS_URL | indexed PLAN";
const MANIFEST: &str = "imprint.json";
static JSON: AtomicBool = AtomicBool::new(false);
/// Report one step: the sentence for a person, or with --json the event for a
/// program. An empty sentence is a step only a program is told about.
fn say(human: &str, event: Value) {
    if JSON.load(Ordering::Relaxed) {
        println!("{event}");
    } else if !human.is_empty() {
        println!("{human}");
    }
}
#[derive(Serialize, Deserialize)]
struct Release {
    version: u32,
    title: String,
    artist: String,
    catalogue_number: String,
    notes: String,
    #[serde(default)]
    cover: String,
    #[serde(default)]
    tags: Vec<String>,
    tracks: Vec<Track>,
}
#[derive(Serialize, Deserialize)]
struct Track {
    file: String,
    title: String,
    artist: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    tags: Vec<String>,
    seconds: f64,
    master: Fingerprint,
}
/// Text another program supplies at import, laid over what the files say.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Meta {
    title: Option<String>,
    artist: Option<String>,
    catalogue_number: Option<String>,
    notes: Option<String>,
    cover: Option<String>,
    tags: Option<Vec<String>>,
    #[serde(default)]
    tracks: Vec<TrackMeta>,
}
/// One entry for a source filename. Identity is explicit so reordering the
/// metadata cannot move text onto a different master.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TrackMeta {
    file: String,
    title: Option<String>,
    artist: Option<String>,
    description: Option<String>,
    tags: Option<Vec<String>>,
}
fn overlay(release: &mut Release, meta: Meta) -> Result<()> {
    ensure!(
        meta.tracks.len() <= release.tracks.len(),
        "metadata describes {} tracks, the folder has {}",
        meta.tracks.len(),
        release.tracks.len()
    );
    // Validate every identity before changing any release fields. A bad file
    // must not leave a half-applied overlay behind for a caller to inspect.
    let mut seen = HashSet::new();
    for m in &meta.tracks {
        ensure!(
            !m.file.trim().is_empty(),
            "metadata track has an empty file"
        );
        ensure!(
            seen.insert(m.file.clone()),
            "duplicate metadata track {}",
            m.file
        );
        let matches = release
            .tracks
            .iter()
            .filter(|t| t.file.as_str() == m.file.as_str())
            .count();
        ensure!(
            matches == 1,
            "metadata track {} matches {matches} masters, expected exactly one",
            m.file
        );
    }
    for (field, value) in [
        (&mut release.title, meta.title),
        (&mut release.artist, meta.artist),
        (&mut release.catalogue_number, meta.catalogue_number),
        (&mut release.notes, meta.notes),
        (&mut release.cover, meta.cover),
    ] {
        if let Some(v) = value {
            *field = v;
        }
    }
    if let Some(v) = meta.tags {
        release.tags = v;
    }
    for m in meta.tracks {
        let Some(t) = release
            .tracks
            .iter_mut()
            .find(|t| t.file.as_str() == m.file.as_str())
        else {
            bail!("metadata track {} disappeared during import", m.file);
        };
        for (field, value) in [
            (&mut t.title, m.title),
            (&mut t.artist, m.artist),
            (&mut t.description, m.description),
        ] {
            if let Some(v) = value {
                *field = v;
            }
        }
        if let Some(v) = m.tags {
            t.tags = v;
        }
    }
    Ok(())
}
#[derive(Serialize, Deserialize)]
struct Asset {
    file: String,
    fingerprint: Fingerprint,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CacheEntry {
    format: u32,
    key: String,
    checksums: Fingerprint,
}

fn local(dir: &Path, name: &str) -> Result<File> {
    let mut parts = Path::new(name).components();
    ensure!(
        matches!(parts.next(), Some(Component::Normal(_))) && parts.next().is_none(),
        "invalid filename {name}"
    );
    let path = dir.join(name);
    ensure!(
        path.symlink_metadata()?.is_file(),
        "expected regular file {name}"
    );
    Ok(File::open(path)?)
}

fn probe(path: &Path) -> Result<(f64, Value)> {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-select_streams",
            "a:0",
            "-show_entries",
            "stream=codec_name:format=duration:format_tags=title,artist,album,album_artist",
            "-of",
            "json",
        ])
        .arg(path.canonicalize()?)
        .output()
        .context("launch ffprobe")?;
    ensure!(out.status.success(), "ffprobe failed on {}", path.display());
    let info: Value = serde_json::from_slice(&out.stdout)?;
    ensure!(
        info["streams"][0]["codec_name"].is_string(),
        "no audio in {}",
        path.display()
    );
    let duration: f64 = info["format"]["duration"]
        .as_str()
        .context("missing duration")?
        .parse()?;
    ensure!(duration.is_finite() && duration > 0., "invalid duration");
    Ok((duration, info["format"]["tags"].clone()))
}
fn tag(tags: &Value, key: &str) -> Option<String> {
    tags.as_object()?
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))?
        .1
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(String::from)
}
fn import(dir: &Path, meta: Option<&Path>) -> Result<()> {
    let dest = dir.join(MANIFEST);
    ensure!(!dest.try_exists()?, "manifest exists, preserving edits");
    // Hashing masters takes a while. Reject a mistyped metadata file first.
    let meta: Option<Meta> = meta
        .map(|p| {
            serde_json::from_reader(File::open(p)?)
                .with_context(|| format!("metadata file {}", p.display()))
        })
        .transpose()?;
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let ext = path
            .extension()
            .and_then(|x| x.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if entry.file_type()?.is_file()
            && matches!(
                ext.as_str(),
                "wav" | "flac" | "aif" | "aiff" | "mp3" | "ogg" | "opus" | "m4a" | "aac"
            )
        {
            files.push(
                entry
                    .file_name()
                    .into_string()
                    .map_err(|_| anyhow::anyhow!("filename is not UTF-8"))?,
            );
        }
    }
    files.sort();
    ensure!(!files.is_empty(), "no supported audio files");
    let mut release = Release {
        version: 1,
        title: dir
            .canonicalize()?
            .file_name()
            .context("missing album directory name")?
            .to_string_lossy()
            .into_owned(),
        artist: String::new(),
        catalogue_number: String::new(),
        notes: String::new(),
        cover: String::new(),
        tags: vec![],
        tracks: vec![],
    };
    for file in files {
        let path = dir.join(&file);
        let (seconds, tags) = probe(&path)?;
        let artist = tag(&tags, "artist").unwrap_or_default();
        if release.tracks.is_empty() {
            release.title = tag(&tags, "album").unwrap_or(release.title);
            release.artist = tag(&tags, "album_artist").unwrap_or_else(|| artist.clone());
        }
        let title = tag(&tags, "title")
            .unwrap_or_else(|| path.file_stem().unwrap().to_string_lossy().into_owned());
        let master = inspect(local(dir, &file)?)?;
        release.tracks.push(Track {
            file,
            title,
            artist,
            description: String::new(),
            tags: vec![],
            seconds,
            master,
        });
    }
    if let Some(meta) = meta {
        overlay(&mut release, meta)?;
    }
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(&mut temp, &release)?;
    temp.flush()?;
    temp.persist_noclobber(&dest)?;
    let (tracks, manifest) = (release.tracks.len(), dest.display().to_string());
    say(
        &format!("Imported {tracks} tracks into {manifest}"),
        json!({"event":"imported","tracks":tracks,"manifest":manifest}),
    );
    Ok(())
}

fn verified(dir: &Path) -> Result<Release> {
    let release: Release = serde_json::from_reader(local(dir, MANIFEST)?)?;
    ensure!(
        release.version == 1 && !release.tracks.is_empty(),
        "unsupported or empty release"
    );
    for t in &release.tracks {
        t.master
            .verify(local(dir, &t.file)?)
            .with_context(|| format!("master changed: {}", t.file))?;
    }
    Ok(release)
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
/// Name a downloaded track is saved under, such as "03 Artist - Title.mp3",
/// without the characters that Windows, macOS or a path separator reserve.
fn download_name(release: &Release, index: usize) -> String {
    let t = &release.tracks[index];
    let name = format!("{:02} {} - {}", index + 1, artist(release, t), t.title);
    let name: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .take(120)
        .collect();
    format!("{}.mp3", name.trim_end())
}
/// A track without an artist of its own is by the release artist.
fn artist<'a>(release: &'a Release, t: &'a Track) -> &'a str {
    if t.artist.trim().is_empty() {
        &release.artist
    } else {
        &t.artist
    }
}
fn asset(dir: &Path, file: String) -> Result<Asset> {
    Ok(Asset {
        fingerprint: inspect(local(dir, &file)?)?,
        file,
    })
}
struct Encoded {
    asset: Asset,
    seconds: f64,
}

/// Encode one track. Source metadata is dropped and the text shown on the page
/// is written instead, so a download still says what it is in a music player.
fn encode_track(
    dir: &Path,
    site: &Path,
    release: &Release,
    cover: Option<&str>,
    index: usize,
) -> Result<Encoded> {
    let t = &release.tracks[index];
    let file = format!("{:02}.mp3", index + 1);
    let output = site.join(&file);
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
    .arg(dir.join(&t.file).canonicalize()?);
    if let Some(cover) = cover {
        cmd.args(["-protocol_whitelist", "file", "-i"])
            .arg(site.join(cover).canonicalize()?);
    }
    cmd.args(["-map", "0:a:0"]);
    if cover.is_some() {
        // The staged cover is already clean. A copy of at most 1000 pixels
        // keeps a large original from being repeated in every track.
        cmd.args([
            "-map",
            "1:v:0",
            "-frames:v",
            "1",
            "-c:v",
            "mjpeg",
            "-vf",
            "scale='min(1000,iw)':'min(1000,ih)':force_original_aspect_ratio=decrease",
            "-pix_fmt",
            "yuvj420p",
            "-q:v",
            "3",
            "-flags:v",
            "+bitexact",
            "-disposition:v",
            "attached_pic",
        ]);
    }
    cmd.args([
        "-map_metadata",
        "-1",
        "-map_metadata:s:a",
        "-1",
        "-map_chapters",
        "-1",
        "-id3v2_version",
        "3",
    ]);
    let number = format!("{}/{}", index + 1, release.tracks.len());
    for (key, value) in [
        ("title", t.title.as_str()),
        ("artist", artist(release, t)),
        ("album", &release.title),
        ("album_artist", &release.artist),
        ("track", &number),
    ] {
        cmd.arg("-metadata").arg(format!("{key}={value}"));
    }
    if cover.is_some() {
        cmd.args(["-metadata:s:v", "comment=Cover (front)"]);
    }
    let status = cmd
        .args(["-ac", "2", "-c:a", "libmp3lame", "-b:a", "320k"])
        .arg(site.canonicalize()?.join(&file))
        .status()?;
    ensure!(status.success(), "encoding failed for {}", t.file);
    let (seconds, _) = probe(&output)?;
    ensure!(
        (seconds - t.seconds).abs() < 1.0,
        "duration mismatch for {}",
        t.file
    );
    t.master.verify(local(dir, &t.file)?)?;
    Ok(Encoded {
        asset: asset(site, file)?,
        seconds,
    })
}

/// Encode every track, one ffmpeg per core, and hand the results to `done` in
/// track order. libmp3lame is single-threaded, so an album encoded one track
/// at a time leaves the rest of the machine idle. After a failure no new track
/// starts, and the error reported is that of the earliest failed track.
fn encode_tracks(
    dir: &Path,
    site: &Path,
    release: &Release,
    cover: Option<&str>,
    mut done: impl FnMut(usize, Encoded),
) -> Result<()> {
    let tracks = &release.tracks;
    let workers = thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(tracks.len());
    let (next, stop) = (AtomicUsize::new(0), AtomicBool::new(false));
    let (send, results) = mpsc::channel();
    thread::scope(|scope| {
        for _ in 0..workers {
            let (send, next, stop) = (send.clone(), &next, &stop);
            scope.spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= tracks.len() {
                        break;
                    }
                    let result = encode_track(dir, site, release, cover, i);
                    if result.is_err() {
                        stop.store(true, Ordering::Relaxed);
                    }
                    if send.send((i, result)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(send);
        // Tracks finish in any order. Hold early ones until their turn.
        let mut waiting = BTreeMap::new();
        let mut turn = 0;
        for (i, result) in results {
            waiting.insert(i, result);
            while let Some(result) = waiting.remove(&turn) {
                done(turn, result?);
                turn += 1;
            }
        }
        // A failed track leaves a gap only if an earlier one never started,
        // which cannot happen: indices are handed out in order.
        ensure!(turn == tracks.len(), "encoding stopped early");
        Ok(())
    })
}

fn tool_version(program: &str) -> Result<String> {
    let out = Command::new(program)
        .arg("-version")
        .output()
        .with_context(|| format!("launch {program}"))?;
    ensure!(out.status.success(), "{program} -version failed");
    let version = String::from_utf8(out.stdout)?;
    version
        .lines()
        .next()
        .map(String::from)
        .context("empty encoder version")
}

fn export_cache_key(dir: &Path, release: &Release) -> Result<String> {
    // Bump the domain version whenever export semantics change. Source master
    // fingerprints, all display metadata, cover bytes and tool versions bind
    // the key; a cache hit never bypasses verified().
    let mut material = b"imprint-export-cache-v2\0".to_vec();
    material.extend(serde_json::to_vec(release)?);
    material.extend(include_str!("header.html").as_bytes());
    material.extend(include_str!("player.html").as_bytes());
    material.extend(tool_version("ffmpeg")?.as_bytes());
    material.extend(tool_version("ffprobe")?.as_bytes());
    if !release.cover.is_empty() {
        material.extend(serde_json::to_vec(&inspect(local(dir, &release.cover)?)?)?);
    }
    Ok(inspect(&material[..])?.sha256)
}

fn export(dir: &Path, dest: &Path) -> Result<Release> {
    export_with_cache(dir, dest, Some(&dir.join(".imprint-cache")))
}

fn export_with_cache(dir: &Path, dest: &Path, cache: Option<&Path>) -> Result<Release> {
    ensure!(!dest.try_exists()?, "choose a new site directory");
    let release = verified(dir)?;
    let cache_key = cache
        .map(|root| export_cache_key(dir, &release).map(|key| (root, key)))
        .transpose()?;
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let temp = tempfile::tempdir_in(parent)?;
    let site = temp.path();
    if let Some((root, key)) = &cache_key {
        if restore_cached_site(root, key, site)? {
            fs::rename(site, dest)?;
            say(
                &format!("Reused cached site with {} tracks", release.tracks.len()),
                json!({"event":"exported","tracks":release.tracks.len(),"cache":"hit"}),
            );
            return Ok(release);
        }
    }
    let mut assets = vec![];
    let mut page = include_str!("header.html").replace("{{title}}", &escape(&release.title));
    let cover = if release.cover.is_empty() {
        None
    } else {
        Some(cover::encode(dir, &release.cover, site)?)
    };
    page.push_str(&format!(
        "<header>IMPRINT &nbsp; / &nbsp; {}</header>{}<h1>{}</h1><h2>{}</h2><p>{}</p>",
        escape(&release.catalogue_number),
        cover.map_or(String::new(), |file| format!(
            "<img src=\"{file}\" alt=\"Cover art\">"
        )),
        escape(&release.title),
        escape(&release.artist),
        escape(&release.notes)
    ));
    encode_tracks(dir, site, &release, cover, |i, encoded| {
        let (num, t) = (i + 1, &release.tracks[i]);
        let file = encoded.asset.file.clone();
        assets.push(encoded.asset);
        say(
            "",
            json!({"event":"encoded","track":num,"of":release.tracks.len()}),
        );
        let secs = encoded.seconds.round() as u64;
        page.push_str(&format!("<article><strong>{num:02} &nbsp; {}</strong><span>{}:{:02}</span><div>{}</div>{}<audio controls preload=none src=\"{file}\"></audio><a href=\"{file}\" download=\"{}\">MP3 ↓</a></article>",escape(&t.title),secs/60,secs%60,escape(&t.artist),if t.description.is_empty(){String::new()}else{format!("<p>{}</p>",escape(&t.description))},escape(&download_name(&release, i))));
    })?;
    page.push_str(
        "<footer><a href=\"checksums.json\">Verify files · SHA-256 / CID</a></footer></main>",
    );
    page.push_str(include_str!("player.html"));
    if let Some(file) = cover {
        assets.push(asset(site, file.into())?);
    }
    fs::write(site.join("index.html"), page)?;
    assets.push(asset(site, "index.html".into())?);
    fs::write(
        site.join("checksums.json"),
        serde_json::to_vec_pretty(&assets)?,
    )?;
    audit(site)?;
    let cache_status = if let Some((root, key)) = &cache_key {
        store_cached_site(root, key, site)?;
        "miss"
    } else {
        "bypass"
    };
    fs::rename(site, dest)?;
    say(
        &format!("Built site with {} tracks", release.tracks.len()),
        json!({"event":"exported","tracks":release.tracks.len(),"cache":cache_status}),
    );
    Ok(release)
}

fn site_assets(site: &Path) -> Result<Vec<Asset>> {
    ensure!(
        site.symlink_metadata()?.is_dir(),
        "expected a real site directory"
    );
    let assets: Vec<Asset> = serde_json::from_reader(local(site, "checksums.json")?)?;
    ensure!(assets.len() >= 2, "incomplete checksums");
    // Numbered MP3s, then an optional cover, then the page.
    let cover = assets.len() >= 3
        && matches!(
            assets[assets.len() - 2].file.as_str(),
            "cover.png" | "cover.jpg"
        );
    let tracks = assets.len() - 1 - usize::from(cover);
    for (i, a) in assets.iter().enumerate() {
        let expected = if i + 1 == assets.len() {
            "index.html".into()
        } else if i == tracks {
            a.file.clone()
        } else {
            format!("{:02}.mp3", i + 1)
        };
        ensure!(a.file == expected, "missing or unexpected asset {expected}");
        a.fingerprint
            .verify(local(site, &a.file)?)
            .with_context(|| format!("changed asset {}", a.file))?;
    }
    Ok(assets)
}

fn audit(site: &Path) -> Result<()> {
    let assets = site_assets(site)?;
    say(
        &format!("Verified {} site files", assets.len()),
        json!({"event":"audited","files":assets.len()}),
    );
    Ok(())
}

fn copy_local(source: &Path, destination: &Path, name: &str) -> Result<()> {
    let _input = local(source, name)?;
    fs::copy(source.join(name), destination.join(name))?;
    Ok(())
}

fn copy_site(source: &Path, destination: &Path) -> Result<()> {
    // Copy only declared assets, never extra files that happen to be in a
    // cache entry. Both source and destination are fingerprint-checked.
    let assets = site_assets(source)?;
    for asset in &assets {
        copy_local(source, destination, &asset.file)?;
    }
    copy_local(source, destination, "checksums.json")?;
    site_assets(destination)?;
    Ok(())
}

fn validate_cached_entry(entry: &Path, key: &str) -> Result<()> {
    let metadata: CacheEntry = serde_json::from_reader(local(entry, "cache.json")?)?;
    ensure!(
        metadata.format == 1 && metadata.key == key,
        "cache key or format mismatch"
    );
    metadata.checksums.verify(local(entry, "checksums.json")?)?;
    site_assets(entry)?;
    Ok(())
}

fn remove_cache_entry(entry: &Path) -> Result<()> {
    if fs::symlink_metadata(entry)?.is_dir() {
        fs::remove_dir_all(entry)?;
    } else {
        fs::remove_file(entry)?;
    }
    Ok(())
}

fn restore_cached_site(root: &Path, key: &str, destination: &Path) -> Result<bool> {
    let entry = root.join("exports").join(key);
    match fs::symlink_metadata(&entry) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    }
    if let Err(error) = validate_cached_entry(&entry, key) {
        // A cache is disposable. Never reuse a partial or changed entry, and
        // do not let its partial copy contaminate the fresh staging site.
        remove_cache_entry(&entry)?;
        say(
            "Ignored invalid export cache; rebuilding",
            json!({"event":"cache-invalid","message":format!("{error:#}")}),
        );
        return Ok(false);
    }
    copy_site(&entry, destination)?;
    Ok(true)
}

fn store_cached_site(root: &Path, key: &str, site: &Path) -> Result<()> {
    let exports = root.join("exports");
    fs::create_dir_all(&exports)?;
    let temp = tempfile::tempdir_in(&exports)?;
    let staged = temp.path().join("entry");
    fs::create_dir(&staged)?;
    copy_site(site, &staged)?;
    let metadata = CacheEntry {
        format: 1,
        key: key.to_string(),
        checksums: inspect(local(&staged, "checksums.json")?)?,
    };
    fs::write(
        staged.join("cache.json"),
        serde_json::to_vec_pretty(&metadata)?,
    )?;
    let entry = exports.join(key);
    match fs::rename(&staged, &entry) {
        Ok(()) => {}
        // Another exporter may have populated the same content key first.
        Err(_) if entry.is_dir() => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let mut args: Vec<_> = env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "--json") {
        args.remove(0);
        JSON.store(true, Ordering::Relaxed);
    }
    let result = command(&args).await;
    if let (true, Err(e)) = (JSON.load(Ordering::Relaxed), &result) {
        println!("{}", json!({"event":"error","message":format!("{e:#}")}));
        std::process::exit(1);
    }
    result
}
async fn command(args: &[String]) -> Result<()> {
    match args {
        [cmd, dir, did, dest] if cmd == "plan" => {
            publish::plan(Path::new(dir), did, Path::new(dest))?
        }
        [cmd, dir, flag, hash] if cmd == "publish" && flag == "--public" => {
            publish::publish(Path::new(dir), hash).await?
        }
        [cmd, dir, endpoint] if cmd == "verify-published" => {
            publish::verify(Path::new(dir), endpoint).await?
        }
        [cmd, dir] if cmd == "indexed" => publish::indexed(Path::new(dir)).await?,
        [cmd, dir, flag, meta] if cmd == "import" && flag == "--meta" => {
            import(Path::new(dir), Some(Path::new(meta)))?
        }
        [cmd] if cmd == "--help" || cmd == "-h" => println!("{HELP}"),
        [cmd, path] => {
            let p = Path::new(path);
            match cmd.as_str() {
                "import" => import(p, None)?,
                "verify" => {
                    let tracks = verified(p)?.tracks.len();
                    say(
                        &format!("Verified {tracks} masters"),
                        json!({"event":"verified","tracks":tracks}),
                    )
                }
                "audit" => audit(p)?,
                "inspect" => println!(
                    "{}",
                    serde_json::to_string_pretty(&inspect(File::open(p)?)?)?
                ),
                _ => bail!(HELP),
            }
        }
        [cmd, file, host, did] if cmd == "check-blob" => blob::check(file, host, did)?,
        [cmd, dir, dest, flag] if cmd == "export" && flag == "--no-cache" => {
            export_with_cache(Path::new(dir), Path::new(dest), None)?;
        }
        [cmd, dir, dest, flag, cache] if cmd == "export" && flag == "--cache" => {
            export_with_cache(Path::new(dir), Path::new(dest), Some(Path::new(cache)))?;
        }
        [cmd, dir, dest] if cmd == "export" => {
            export(Path::new(dir), Path::new(dest))?;
        }
        _ => bail!(HELP),
    }
    Ok(())
}
