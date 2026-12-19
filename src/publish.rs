use super::*;
use jacquard::{
    api::com_atproto::repo::{create_record::CreateRecord, upload_blob::UploadBlob},
    common::types::{
        did::Did,
        tid::{Ticker, Tid},
    },
    oauth::{client::OAuthClient, scopes::Scopes, types::AuthorizeOptions},
    xrpc::XrpcClient,
};
use serde_json::json;
use std::{collections::HashSet, io::Read, time::Duration};
use unicode_segmentation::UnicodeSegmentation;

const TRACK: &str = "fm.plyr.track";
const LIST: &str = "fm.plyr.list";
const SCOPE: &str =
    "atproto repo:fm.plyr.track?action=create repo:fm.plyr.list?action=create blob:audio/mpeg";
const PLAN: &str = "publication.json";
const LIMIT: u64 = 104857600;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    version: u8,
    did: String,
    album: String,
    key: String,
    created_at: String,
    tracks: Vec<Item>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    key: String,
    title: String,
    artist: String,
    duration: u64,
    audio: Fingerprint,
}

fn valid(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 256 && !s.chars().any(char::is_control)
}
fn audio_name(i: usize) -> String {
    format!("{:02}.mp3", i + 1)
}
/// Limits from the fm.plyr.track and fm.plyr.list lexicons that need no audio.
fn check_names<'a>(
    did: &str,
    album: &str,
    tracks: impl ExactSizeIterator<Item = (&'a str, &'a str)>,
) -> Result<()> {
    ensure!(Did::new(did).is_ok(), "expected a DID, not a handle");
    ensure!(
        (1..=500).contains(&tracks.len()),
        "expected 1–500 tracks in a v1 plan"
    );
    ensure!(
        valid(album) && album.graphemes(true).count() <= 64,
        "album name must fit 64 graphemes and 256 bytes"
    );
    for (i, (title, artist)) in tracks.enumerate() {
        ensure!(
            valid(title) && valid(artist),
            "track {} needs a title and artist of 1–256 bytes",
            i + 1
        );
    }
    Ok(())
}
fn inherited<'a>(artist: &'a str, release: &'a str) -> &'a str {
    if artist.trim().is_empty() {
        release
    } else {
        artist
    }
}
impl Plan {
    fn check(&self) -> Result<()> {
        ensure!(self.version == 1, "expected a v1 plan");
        check_names(
            &self.did,
            &self.album,
            self.tracks
                .iter()
                .map(|t| (t.title.as_str(), t.artist.as_str())),
        )?;
        chrono::DateTime::parse_from_rfc3339(&self.created_at)?;
        let mut keys = HashSet::new();
        for key in std::iter::once(&self.key).chain(self.tracks.iter().map(|t| &t.key)) {
            ensure!(
                Tid::new(key).is_ok() && keys.insert(key),
                "invalid or duplicate record key"
            );
        }
        for (i, t) in self.tracks.iter().enumerate() {
            ensure!(
                (1..=LIMIT).contains(&t.audio.bytes),
                "track {} outside plyr.fm 100 MiB limit",
                i + 1
            );
        }
        Ok(())
    }
    fn uri(&self, collection: &str, key: &str) -> String {
        format!("at://{}/{collection}/{key}", self.did)
    }
    fn track(&self, t: &Item) -> Value {
        json!({"$type":TRACK,"createdAt":self.created_at,"title":t.title,"artist":t.artist,"duration":t.duration,"album":self.album,"fileType":"mp3","audioBlob":{"$type":"blob","ref":{"$link":t.audio.cid},"mimeType":"audio/mpeg","size":t.audio.bytes}})
    }
    fn list(&self, items: Vec<Value>) -> Value {
        json!({"$type":LIST,"listType":"album","name":self.album,"createdAt":self.created_at,"items":items})
    }
}
pub fn plan(dir: &Path, did: &str, dest: &Path) -> Result<()> {
    ensure!(
        !dest.try_exists()?,
        "use a new directory, or reuse the previous plan for retries"
    );
    // Encoding an album takes minutes. Reject what the manifest already shows first.
    let draft: Release = serde_json::from_reader(local(dir, MANIFEST)?)?;
    check_names(
        did,
        &draft.title,
        draft
            .tracks
            .iter()
            .map(|t| (t.title.as_str(), inherited(&t.artist, &draft.artist))),
    )
    .with_context(|| format!("nothing was encoded, fix the DID or {MANIFEST} and plan again"))?;
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let tmp = tempfile::tempdir_in(parent)?;
    let site = tmp.path().join("site");
    let r = export(dir, &site)?;
    let mut keys = Ticker::new();
    let mut tracks = vec![];
    for (i, t) in r.tracks.into_iter().enumerate() {
        let audio = inspect(local(&site, &audio_name(i))?)?;
        tracks.push(Item {
            key: keys.next(None).to_string(),
            title: t.title,
            artist: inherited(&t.artist, &r.artist).into(),
            duration: t.seconds.round() as u64,
            audio,
        });
    }
    let p = Plan {
        version: 1,
        did: did.into(),
        album: r.title,
        key: keys.next(None).to_string(),
        created_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        tracks,
    };
    p.check()?;
    let bytes = serde_json::to_vec_pretty(&p)?;
    fs::write(tmp.path().join(PLAN), &bytes)?;
    fs::rename(tmp.path(), dest)?;
    println!("{}\nPublic MP3 release preview only. Review {}/site and save this plan for retries.\nPlan SHA-256: {}",String::from_utf8(bytes.clone())?,dest.display(),inspect(&bytes[..])?.sha256);
    Ok(())
}

trait Writer {
    async fn upload(&self, bytes: Vec<u8>) -> Result<Value>;
    async fn create(&self, body: Value) -> Result<Value>;
}
struct Oauth<C>(C);
impl<C: XrpcClient + Sync> Writer for Oauth<C> {
    async fn upload(&self, bytes: Vec<u8>) -> Result<Value> {
        let mut opts = self.0.opts().await;
        opts.extra_headers.push((
            http::header::CONTENT_TYPE,
            http::HeaderValue::from_static("audio/mpeg"),
        ));
        let result = self
            .0
            .send_with_opts(UploadBlob { body: bytes.into() }, opts)
            .await?
            .into_output()?;
        Ok(serde_json::to_value(result.blob)?)
    }
    async fn create(&self, body: Value) -> Result<Value> {
        let request: CreateRecord = serde_json::from_value(body)?;
        let result = self.0.send(request).await?.into_output()?;
        Ok(serde_json::to_value(result)?)
    }
}

pub async fn publish(dir: &Path, hash: &str) -> Result<()> {
    let bytes = fs::read(dir.join(PLAN))?;
    ensure!(
        inspect(&bytes[..])?
            .sha256
            .eq_ignore_ascii_case(hash.trim()),
        "plan changed or wrong preview digest"
    );
    let plan: Plan = serde_json::from_slice(&bytes)?;
    plan.check()?;
    let site = dir.join("site");
    for (i, t) in plan.tracks.iter().enumerate() {
        t.audio.verify(local(&site, &audio_name(i))?)?;
    }
    let opts = AuthorizeOptions {
        scopes: Scopes::new(SCOPE.into())?,
        ..Default::default()
    };
    let session = OAuthClient::with_memory_store()
        .login_with_local_server(
            &plan.did,
            opts,
            jacquard::oauth::loopback::LoopbackConfig {
                port: jacquard::oauth::loopback::LoopbackPort::Ephemeral,
                ..Default::default()
            },
        )
        .await
        .context("browser OAuth failed")?;
    let (did, _) = session.session_info().await;
    ensure!(did.as_str() == plan.did, "account differs from preview");
    let endpoint = session.endpoint().await.to_string();
    let reader = Reader::new(&endpoint)?;
    run(&plan, &site, &reader, Some(&Oauth(session))).await
}

struct Reader {
    http: reqwest::Client,
    base: String,
}
impl Reader {
    fn new(endpoint: &str) -> Result<Self> {
        let url = reqwest::Url::parse(endpoint)?;
        ensure!(
            url.scheme() == "https"
                && url.host().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "expected HTTPS PDS URL"
        );
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(300))
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            base: endpoint.trim_end_matches('/').into(),
        })
    }
    async fn record(&self, did: &str, collection: &str, key: &str) -> Result<Option<Value>> {
        let response = self
            .http
            .get(format!("{}/xrpc/com.atproto.repo.getRecord", self.base))
            .query(&[("repo", did), ("collection", collection), ("rkey", key)])
            .send()
            .await?;
        let status = response.status();
        let body: Value = response.json().await?;
        if matches!(status.as_u16(), 400 | 404) && body["error"] == "RecordNotFound" {
            return Ok(None);
        }
        ensure!(status == 200, "record lookup failed ({status})");
        Ok(Some(body))
    }
    async fn verify_audio(&self, did: &str, audio: &Fingerprint) -> Result<()> {
        let mut response = self
            .http
            .get(format!("{}/xrpc/com.atproto.sync.getBlob", self.base))
            .query(&[("did", did), ("cid", &audio.cid)])
            .send()
            .await?;
        ensure!(
            response.status() == 200,
            "audio unavailable ({})",
            response.status()
        );
        let mut check = imprint_diagnostics::StreamCheck::new(audio);
        while let Some(chunk) = response.chunk().await? {
            check.update(&chunk)?;
        }
        check.finish()?;
        Ok(())
    }
}

async fn ensure_record<W: Writer>(
    reader: &Reader,
    writer: Option<&W>,
    plan: &Plan,
    key: &str,
    value: Value,
    audio: Option<(&Path, usize, &Item)>,
) -> Result<Value> {
    let collection = value["$type"].as_str().context("missing type")?;
    let uri = plan.uri(collection, key);
    let mut found = reader.record(&plan.did, collection, key).await?;
    let mut created = None;
    if found.is_none() {
        let writer = writer.context("record missing from PDS")?;
        if let Some((site, i, t)) = audio {
            let mut data = Vec::new();
            local(site, &audio_name(i))?
                .take(t.audio.bytes + 1)
                .read_to_end(&mut data)?;
            t.audio.verify(&data[..])?;
            ensure!(
                writer.upload(data).await? == value["audioBlob"],
                "uploaded blob metadata differs from preview"
            );
        }
        let body = json!({"repo":plan.did,"collection":collection,"rkey":key,"record":value});
        let result = writer.create(body).await?;
        ensure!(result["uri"] == uri, "unexpected create URI");
        created = Some(result["cid"].clone());
        found = reader.record(&plan.did, collection, key).await?;
    }
    let record = found.context("record unavailable after write, retry with same plan")?;
    ensure!(
        record["uri"] == uri && record["value"] == value,
        "record conflict at {uri}, refusing overwrite"
    );
    let cid = record["cid"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("missing record CID")?;
    if let Some(expected) = created {
        ensure!(expected == cid, "record CID changed during readback");
    }
    if let Some((_, _, t)) = audio {
        reader.verify_audio(&plan.did, &t.audio).await?;
    }
    println!("Verified {uri} {cid}");
    Ok(json!({"subject":{"uri":uri,"cid":cid}}))
}
async fn run<W: Writer>(p: &Plan, site: &Path, reader: &Reader, writer: Option<&W>) -> Result<()> {
    let mut items = vec![];
    for (i, t) in p.tracks.iter().enumerate() {
        items.push(
            ensure_record(reader, writer, p, &t.key, p.track(t), Some((site, i, t)))
                .await
                .with_context(|| format!("track {}", i + 1))?,
        );
    }
    ensure_record(reader, writer, p, &p.key, p.list(items), None)
        .await
        .context("album")?;
    Ok(())
}
pub async fn verify(dir: &Path, endpoint: &str) -> Result<()> {
    let p: Plan = serde_json::from_reader(local(dir, PLAN)?)?;
    p.check()?;
    let reader = Reader::new(endpoint)?;
    run::<NoWrites>(&p, dir, &reader, None).await
}
enum NoWrites {}
impl Writer for NoWrites {
    async fn upload(&self, _: Vec<u8>) -> Result<Value> {
        match *self {}
    }
    async fn create(&self, _: Value) -> Result<Value> {
        match *self {}
    }
}

pub async fn indexed(dir: &Path) -> Result<()> {
    let p: Plan = serde_json::from_reader(local(dir, PLAN)?)?;
    p.check()?;
    let http = Reader::new("https://api.plyr.fm")?.http;
    let mut missing = 0;
    for (method, uri) in p
        .tracks
        .iter()
        .map(|t| ("getTrack", p.uri(TRACK, &t.key)))
        .chain(std::iter::once(("getAlbum", p.uri(LIST, &p.key))))
    {
        let response = http
            .get(format!(
                "https://api.plyr.fm/xrpc/fm.plyr.unspecced.{method}"
            ))
            .query(&[("uri", &uri)])
            .send()
            .await?;
        let status = response.status();
        let visible = status == 200
            && response.json::<Value>().await.is_ok_and(|v| {
                v.is_object() && v.get("error").is_none() && v["record"]["uri"] == uri
            });
        println!(
            "{uri} {status} {}",
            if visible { "visible" } else { "unconfirmed" }
        );
        if !visible {
            missing += 1;
        }
    }
    ensure!(
        missing == 0,
        "{missing} plyr.fm lookups unconfirmed, try again later"
    );
    Ok(())
}

#[cfg(test)]
mod tests;
