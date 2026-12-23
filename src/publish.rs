use super::*;
use jacquard::{
    api::com_atproto::repo::{create_record::CreateRecord, upload_blob::UploadBlob},
    client::FileAuthStore,
    common::{
        session::SessionHint,
        types::{
            did::Did,
            tid::{Ticker, Tid},
        },
    },
    oauth::{client::OAuthClient, scopes::Scopes, types::AuthorizeOptions},
    xrpc::XrpcClient,
};
use std::{
    collections::HashSet,
    io::{Read, Write},
    time::Duration,
};
use unicode_segmentation::UnicodeSegmentation;

const TRACK: &str = "fm.plyr.track";
const LIST: &str = "fm.plyr.list";
const SCOPE: &str =
    "atproto repo:fm.plyr.track?action=create repo:fm.plyr.list?action=create blob:audio/mpeg";
const PLAN: &str = "publication.json";
const SESSION: &str = "oauth-session.json";
const LIMIT: u64 = 104857600;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    version: u8,
    did: String,
    album: String,
    key: String,
    created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cover: Option<Cover>,
    tracks: Vec<Item>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cover {
    file: String,
    mime: String,
    image: Fingerprint,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    key: String,
    title: String,
    artist: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    description: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tags: Vec<String>,
    duration: u64,
    audio: Fingerprint,
}
/// Text of one track, as the manifest or the plan holds it.
struct Names<'a> {
    title: &'a str,
    artist: &'a str,
    description: &'a str,
    tags: &'a [String],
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
    tracks: impl ExactSizeIterator<Item = Names<'a>>,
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
    for (i, t) in tracks.enumerate() {
        ensure!(
            valid(t.title) && valid(t.artist),
            "track {} needs a title and artist of 1–256 bytes",
            i + 1
        );
        ensure!(
            t.description.len() <= 5000
                && !t.description.chars().any(|c| c.is_control() && c != '\n'),
            "track {} description must fit 5000 bytes, with no control characters except newlines",
            i + 1
        );
        ensure!(
            t.tags.len() <= 20 && t.tags.iter().all(|tag| valid(tag) && tag.len() <= 50),
            "track {} takes at most 20 tags of 1–50 bytes",
            i + 1
        );
    }
    Ok(())
}
fn blob(mime: &str, f: &Fingerprint) -> Value {
    json!({"$type":"blob","ref":{"$link":f.cid},"mimeType":mime,"size":f.bytes})
}
/// Read a staged file into memory after checking it against the plan.
fn staged(site: &Path, name: &str, expected: &Fingerprint) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    local(site, name)?
        .take(expected.bytes + 1)
        .read_to_end(&mut data)?;
    expected.verify(&data[..])?;
    Ok(data)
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
            self.tracks.iter().map(|t| Names {
                title: &t.title,
                artist: &t.artist,
                description: &t.description,
                tags: &t.tags,
            }),
        )?;
        if let Some(c) = &self.cover {
            ensure!(
                cover::kind(&c.file)? == (c.file.as_str(), c.mime.as_str())
                    && (1..=cover::LIMIT).contains(&c.image.bytes),
                "cover must be a staged PNG or JPEG within the plyr.fm 10 MB limit"
            );
        }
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
    /// Optional fields are left out when empty, so a plan made before they
    /// existed still describes the records it already published.
    fn track(&self, t: &Item) -> Value {
        let mut v = json!({"$type":TRACK,"createdAt":self.created_at,"title":t.title,"artist":t.artist,"duration":t.duration,"album":self.album,"fileType":"mp3","audioBlob":blob("audio/mpeg",&t.audio)});
        if !t.description.is_empty() {
            v["description"] = json!(t.description);
        }
        if !t.tags.is_empty() {
            v["tags"] = json!(t.tags);
        }
        self.with_cover(v)
    }
    fn list(&self, items: Vec<Value>) -> Value {
        self.with_cover(json!({"$type":LIST,"listType":"album","name":self.album,"createdAt":self.created_at,"items":items}))
    }
    fn with_cover(&self, mut record: Value) -> Value {
        if let Some(c) = &self.cover {
            record["imageBlob"] = blob(&c.mime, &c.image);
        }
        record
    }
    /// Image uploads are requested only for a plan that has a cover.
    fn scope(&self) -> String {
        match &self.cover {
            Some(c) => SCOPE.replace(
                "blob:audio/mpeg",
                &format!("blob?accept=audio/mpeg&accept={}", c.mime),
            ),
            None => SCOPE.into(),
        }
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
        draft.tracks.iter().map(|t| Names {
            title: &t.title,
            artist: inherited(&t.artist, &draft.artist),
            description: &t.description,
            tags: if t.tags.is_empty() {
                &draft.tags
            } else {
                &t.tags
            },
        }),
    )
    .and_then(|()| {
        if !draft.cover.is_empty() {
            cover::kind(&draft.cover)?;
            local(dir, &draft.cover)?;
        }
        Ok(())
    })
    .with_context(|| format!("nothing was encoded, fix the DID or {MANIFEST} and plan again"))?;
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let tmp = tempfile::tempdir_in(parent)?;
    let site = tmp.path().join("site");
    let r = export(dir, &site)?;
    let cover = if r.cover.is_empty() {
        None
    } else {
        let (file, mime) = cover::kind(&r.cover)?;
        Some(Cover {
            file: file.into(),
            mime: mime.into(),
            image: inspect(local(&site, file)?)?,
        })
    };
    let mut keys = Ticker::new();
    let mut tracks = vec![];
    for (i, t) in r.tracks.into_iter().enumerate() {
        let audio = inspect(local(&site, &audio_name(i))?)?;
        tracks.push(Item {
            key: keys.next(None).to_string(),
            title: t.title,
            artist: inherited(&t.artist, &r.artist).into(),
            description: t.description,
            tags: if t.tags.is_empty() {
                r.tags.clone()
            } else {
                t.tags
            },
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
        cover,
        tracks,
    };
    p.check()?;
    let bytes = serde_json::to_vec_pretty(&p)?;
    fs::write(tmp.path().join(PLAN), &bytes)?;
    fs::rename(tmp.path(), dest)?;
    let sha256 = inspect(&bytes[..])?.sha256;
    say(
        &format!(
            "{}\nPublic MP3 release preview only. Review {}/site and save this plan for retries.\nPlan SHA-256: {sha256}",
            String::from_utf8(bytes.clone())?,
            dest.display()
        ),
        json!({"event":"planned","plan":dest.display().to_string(),"sha256":sha256,"publication":serde_json::to_value(&p)?}),
    );
    Ok(())
}

trait Writer {
    async fn upload(&self, bytes: Vec<u8>, mime: &str) -> Result<Value>;
    async fn create(&self, body: Value) -> Result<Value>;
}
struct Oauth<C>(C);
impl<C: XrpcClient + Sync> Writer for Oauth<C> {
    async fn upload(&self, bytes: Vec<u8>, mime: &str) -> Result<Value> {
        let mut opts = self.0.opts().await;
        opts.extra_headers.push((
            http::header::CONTENT_TYPE,
            http::HeaderValue::from_str(mime)?,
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

fn oauth_store(dir: &Path) -> Result<FileAuthStore> {
    let path = dir.join(SESSION);
    if path.try_exists()? {
        ensure!(
            path.symlink_metadata()?.is_file(),
            "expected regular file {SESSION}"
        );
    } else {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&path)?;
        file.write_all(b"{}")?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    }
    FileAuthStore::try_new(path).context("failed to initialize OAuth session store")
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
    if let Some(c) = &plan.cover {
        c.image.verify(local(&site, &c.file)?)?;
    }
    say("", json!({"event":"authorizing","did":plan.did}));
    let opts = AuthorizeOptions {
        scopes: Scopes::new(plan.scope().into())?,
        ..Default::default()
    };
    let store = oauth_store(dir)?;
    let hint = SessionHint::from_input(plan.did.as_str());
    let session = OAuthClient::with_default_config(store)
        .resume_or_login_with_local_server(
            &hint,
            opts,
            jacquard::oauth::loopback::LoopbackConfig {
                port: jacquard::oauth::loopback::LoopbackPort::Ephemeral,
                ..Default::default()
            },
        )
        .await
        .context("OAuth session resume or browser login failed")?
        .context("no OAuth session available")?;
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
    async fn verify_blob(&self, did: &str, audio: &Fingerprint) -> Result<()> {
        let mut response = self
            .http
            .get(format!("{}/xrpc/com.atproto.sync.getBlob", self.base))
            .query(&[("did", did), ("cid", &audio.cid)])
            .send()
            .await?;
        ensure!(
            response.status() == 200,
            "blob unavailable ({})",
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

/// One publish or read-only pass over a plan.
struct Job<'a, W> {
    plan: &'a Plan,
    site: &'a Path,
    reader: &'a Reader,
    writer: Option<&'a W>,
    cover_sent: bool,
}
impl<W: Writer> Job<'_, W> {
    async fn ensure_record(
        &mut self,
        key: &str,
        value: Value,
        audio: Option<(usize, &Item)>,
    ) -> Result<Value> {
        let (plan, reader) = (self.plan, self.reader);
        let collection = value["$type"].as_str().context("missing type")?;
        let uri = plan.uri(collection, key);
        let mut found = reader.record(&plan.did, collection, key).await?;
        let mut created = None;
        if found.is_none() {
            let writer = self.writer.context("record missing from PDS")?;
            // One upload serves every record that refers to the cover.
            if let Some(c) = plan.cover.as_ref().filter(|_| !self.cover_sent) {
                let data = staged(self.site, &c.file, &c.image)?;
                ensure!(
                    writer.upload(data, &c.mime).await? == value["imageBlob"],
                    "uploaded cover metadata differs from preview"
                );
                self.cover_sent = true;
            }
            if let Some((i, t)) = audio {
                say(
                    "",
                    json!({"event":"uploading","track":i + 1,"of":plan.tracks.len(),"bytes":t.audio.bytes}),
                );
                let data = staged(self.site, &audio_name(i), &t.audio)?;
                ensure!(
                    writer.upload(data, "audio/mpeg").await? == value["audioBlob"],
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
        if let Some((_, t)) = audio {
            reader.verify_blob(&plan.did, &t.audio).await?;
        }
        say(
            &format!("Verified {uri} {cid}"),
            json!({"event":"record","uri":uri,"cid":cid}),
        );
        Ok(json!({"subject":{"uri":uri,"cid":cid}}))
    }
}
async fn run<W: Writer>(p: &Plan, site: &Path, reader: &Reader, writer: Option<&W>) -> Result<()> {
    let mut job = Job {
        plan: p,
        site,
        reader,
        writer,
        cover_sent: false,
    };
    let mut items = vec![];
    for (i, t) in p.tracks.iter().enumerate() {
        items.push(
            job.ensure_record(&t.key, p.track(t), Some((i, t)))
                .await
                .with_context(|| format!("track {}", i + 1))?,
        );
    }
    job.ensure_record(&p.key, p.list(items), None)
        .await
        .context("album")?;
    if let Some(c) = &p.cover {
        reader
            .verify_blob(&p.did, &c.image)
            .await
            .context("cover")?;
    }
    say("", json!({"event":"complete","album":p.uri(LIST, &p.key)}));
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
    async fn upload(&self, _: Vec<u8>, _: &str) -> Result<Value> {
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
        say(
            &format!(
                "{uri} {status} {}",
                if visible { "visible" } else { "unconfirmed" }
            ),
            json!({"event":"indexed","uri":uri,"status":status.as_u16(),"visible":visible}),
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
