use super::*;
use jacquard::{client::BasicClient, common::deps::fluent_uri::Uri};
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst},
    Arc,
};
use tiny_http::{Response, Server};

fn fixture() -> Plan {
    let mut keys = Ticker::new();
    Plan {
        version: 1,
        did: "did:plc:abcdefghijklmnopqrstuvwxyz".into(),
        album: "Test".into(),
        key: keys.next(None).to_string(),
        created_at: "2026-12-17T12:00:00.000Z".into(),
        cover: None,
        tracks: vec![Item {
            title: "One".into(),
            artist: "Test".into(),
            description: String::new(),
            tags: vec![],
            key: keys.next(None).to_string(),
            duration: 3,
            audio: inspect(&b"abc"[..]).unwrap(),
        }],
    }
}
#[test]
fn validate_before_auth() {
    let mut p = fixture();
    p.check().unwrap();
    let _: Scopes = Scopes::new(SCOPE.into()).unwrap();
    p.tracks[0].audio.bytes = LIMIT + 1;
    assert!(p.check().is_err());
    p.tracks[0].audio.bytes = 3;
    p.album = "a".repeat(65);
    assert!(p.check().is_err());
    assert!(Reader::new("http://pds.example").is_err());
}
#[tokio::test]
async fn interrupted_publication_and_independent_readback() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    fs::write(tmp.path().join("01.mp3"), b"abc")?;
    let p = fixture();
    let track = p.track(&p.tracks[0]);
    let track_uri = p.uri(TRACK, &p.tracks[0].key);
    let list_uri = p.uri(LIST, &p.key);
    let cid = "bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku";
    let album = p.list(vec![json!({"subject":{"uri":track_uri,"cid":cid}})]);
    let server = Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let client = BasicClient::unauthenticated();
    client.set_base_uri(Uri::parse(base.clone()).unwrap()).await;
    let writer = Oauth(client);
    let reader = Reader {
        base,
        http: reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()?,
    };
    let writes = Arc::new(AtomicUsize::new(0));
    let count = writes.clone();
    let corrupt = Arc::new(AtomicBool::new(true));
    let bad = corrupt.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let done = stop.clone();
    let task =
        std::thread::spawn(move || {
            let mut records = std::collections::HashMap::<String, Value>::new();
            while !done.load(SeqCst) {
                let Some(mut req) = server.recv_timeout(Duration::from_millis(100)).unwrap() else {
                    continue;
                };
                let url = reqwest::Url::parse(&format!("http://localhost{}", req.url())).unwrap();
                let query = url
                    .query_pairs()
                    .collect::<std::collections::HashMap<_, _>>();
                let mut body = vec![];
                req.as_reader().read_to_end(&mut body).unwrap();
                let (status, data) =
                    match url.path() {
                        "/xrpc/com.atproto.repo.getRecord" => {
                            let k = query["rkey"].as_ref();
                            match records.get(k) {
                                Some(v) => (200, v.clone()),
                                None => (400, json!({"error":"RecordNotFound"})),
                            }
                        }
                        "/xrpc/com.atproto.repo.uploadBlob" => {
                            count.fetch_add(1, SeqCst);
                            assert_eq!(body, b"abc");
                            assert!(req.headers().iter().any(|h| h.field.equiv("Content-Type")
                                && h.value.as_str() == "audio/mpeg"));
                            (200, json!({"blob":track["audioBlob"]}))
                        }
                        "/xrpc/com.atproto.repo.createRecord" => {
                            count.fetch_add(1, SeqCst);
                            let v: Value = serde_json::from_slice(&body).unwrap();
                            let uri = if v["collection"] == TRACK {
                                assert_eq!(v["record"], track);
                                &track_uri
                            } else {
                                assert_eq!(v["record"], album);
                                &list_uri
                            };
                            let key = v["rkey"].as_str().unwrap();
                            assert!(uri.ends_with(key));
                            assert!(records
                                .insert(
                                    key.to_owned(),
                                    json!({"uri":uri,"cid":cid,"value":v["record"]})
                                )
                                .is_none());
                            (200, json!({"uri":uri,"cid":cid}))
                        }
                        "/xrpc/com.atproto.sync.getBlob" => {
                            assert_eq!(
                                query["cid"],
                                track["audioBlob"]["ref"]["$link"].as_str().unwrap()
                            );
                            req.respond(Response::from_string(if bad.load(SeqCst) {
                                "abd"
                            } else {
                                "abc"
                            }))
                            .unwrap();
                            continue;
                        }
                        _ => panic!("unexpected URL {url}"),
                    };
                req.respond(Response::from_string(data.to_string()).with_status_code(status))
                    .unwrap();
            }
        });
    let result = run(&p, tmp.path(), &reader, Some(&writer))
        .await
        .unwrap_err();
    assert!(format!("{result:#}").contains("expected"), "{result:#}");
    assert_eq!(writes.load(SeqCst), 2);
    corrupt.store(false, SeqCst);
    run(&p, tmp.path(), &reader, Some(&writer)).await?;
    run(&p, tmp.path(), &reader, Some(&writer)).await?;
    run::<NoWrites>(&p, tmp.path(), &reader, None).await?;
    let mut changed = p;
    changed.tracks[0].title = "conflict".into();
    assert!(run(&changed, tmp.path(), &reader, Some(&writer))
        .await
        .is_err());
    assert_eq!(writes.load(SeqCst), 3);
    stop.store(true, SeqCst);
    task.join().unwrap();
    Ok(())
}

fn with_cover() -> Plan {
    let mut p = fixture();
    p.cover = Some(Cover {
        file: "cover.png".into(),
        mime: "image/png".into(),
        image: inspect(&b"png!"[..]).unwrap(),
    });
    let mut second = Item {
        key: Ticker::new().next(None).to_string(),
        title: "Two".into(),
        artist: "Test".into(),
        description: "First line\nSecond line".into(),
        tags: vec!["ambient".into(), "field recording".into()],
        duration: 3,
        audio: inspect(&b"abc"[..]).unwrap(),
    };
    // A fresh ticker can repeat a key from the fixture's ticker.
    while second.key == p.key || second.key == p.tracks[0].key {
        second.key = Ticker::new().next(None).to_string();
    }
    p.tracks.push(second);
    p
}
#[test]
fn optional_fields_leave_earlier_plans_unchanged() {
    // A plan written before covers, descriptions and tags existed.
    let old = r#"{"version":1,"did":"did:plc:abcdefghijklmnopqrstuvwxyz","album":"Test",
        "key":"3mabcdefghi22","created_at":"2026-12-17T12:00:00.000Z","tracks":[{"key":"3mabcdefghj22",
        "title":"One","artist":"Test","duration":3,"audio":{"bytes":3,
        "sha256":"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        "cid":"bafkreif2pall7dybz7vecqka3zo24irdwabwdi4wc55jznaq75q7eaavvu"}}]}"#;
    let p: Plan = serde_json::from_str(old).unwrap();
    p.check().unwrap();
    assert_eq!(p.scope(), SCOPE);
    assert_eq!(
        p.track(&p.tracks[0]),
        json!({"$type":TRACK,"createdAt":"2026-12-17T12:00:00.000Z","title":"One","artist":"Test",
            "duration":3,"album":"Test","fileType":"mp3","audioBlob":{"$type":"blob",
            "ref":{"$link":"bafkreif2pall7dybz7vecqka3zo24irdwabwdi4wc55jznaq75q7eaavvu"},
            "mimeType":"audio/mpeg","size":3}})
    );
    assert_eq!(
        p.list(vec![]),
        json!({"$type":LIST,"listType":"album","name":"Test",
            "createdAt":"2026-12-17T12:00:00.000Z","items":[]})
    );
    let again = serde_json::to_value(&p).unwrap();
    assert!(again.get("cover").is_none());
    assert!(again["tracks"][0].get("description").is_none());
    assert!(again["tracks"][0].get("tags").is_none());
}
#[test]
fn cover_description_and_tags_in_records() {
    let p = with_cover();
    p.check().unwrap();
    let image = json!({"$type":"blob","ref":{"$link":inspect(&b"png!"[..]).unwrap().cid},
        "mimeType":"image/png","size":4});
    let first = p.track(&p.tracks[0]);
    assert_eq!(first["imageBlob"], image);
    assert!(first.get("description").is_none() && first.get("tags").is_none());
    let second = p.track(&p.tracks[1]);
    assert_eq!(second["description"], "First line\nSecond line");
    assert_eq!(second["tags"], json!(["ambient", "field recording"]));
    assert_eq!(p.list(vec![])["imageBlob"], image);
    // The image permission is requested only alongside a cover, and parses.
    assert!(p.scope().contains("accept=audio/mpeg&accept=image/png"));
    let _: Scopes = Scopes::new(p.scope().into()).unwrap();

    let broken = |change: fn(&mut Plan)| {
        let mut p = with_cover();
        change(&mut p);
        p.check().is_err()
    };
    assert!(broken(|p| p.tracks[0].tags = vec!["t".into(); 21]));
    assert!(broken(|p| p.tracks[0].tags = vec!["a".repeat(51)]));
    assert!(broken(|p| p.tracks[0].tags = vec![" ".into()]));
    assert!(broken(|p| p.tracks[0].description = "a".repeat(5001)));
    assert!(broken(|p| p.tracks[0].description = "tab\there".into()));
    assert!(broken(
        |p| p.cover.as_mut().unwrap().mime = "image/jpeg".into()
    ));
    assert!(broken(|p| p.cover.as_mut().unwrap().file = "art.png".into()));
    assert!(broken(
        |p| p.cover.as_mut().unwrap().image.bytes = cover::LIMIT + 1
    ));
    assert!(!broken(|p| p.tracks[0].tags = vec!["t".into(); 20]));
    assert!(!broken(|p| p.tracks[0].description = "a".repeat(5000)));
}
#[tokio::test]
async fn cover_is_uploaded_once_and_read_back() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    for (name, data) in [("01.mp3", "abc"), ("02.mp3", "abc"), ("cover.png", "png!")] {
        fs::write(tmp.path().join(name), data)?;
    }
    let p = with_cover();
    let cover_cid = p.cover.as_ref().unwrap().image.cid.clone();
    let image = p.list(vec![])["imageBlob"].clone();
    let audio = p.track(&p.tracks[0])["audioBlob"].clone();
    let server = Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    let client = BasicClient::unauthenticated();
    client.set_base_uri(Uri::parse(base.clone()).unwrap()).await;
    let writer = Oauth(client);
    let reader = Reader {
        base,
        http: reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()?,
    };
    let uploads = Arc::new([AtomicUsize::new(0), AtomicUsize::new(0)]);
    let counts = uploads.clone();
    let corrupt = Arc::new(AtomicBool::new(false));
    let bad = corrupt.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let done = stop.clone();
    let did = p.did.clone();
    let task = std::thread::spawn(move || {
        let mut records = std::collections::HashMap::<String, Value>::new();
        while !done.load(SeqCst) {
            let Some(mut req) = server.recv_timeout(Duration::from_millis(100)).unwrap() else {
                continue;
            };
            let url = reqwest::Url::parse(&format!("http://localhost{}", req.url())).unwrap();
            let query = url
                .query_pairs()
                .collect::<std::collections::HashMap<_, _>>();
            let mut body = vec![];
            req.as_reader().read_to_end(&mut body).unwrap();
            let (status, data) = match url.path() {
                "/xrpc/com.atproto.repo.getRecord" => match records.get(query["rkey"].as_ref()) {
                    Some(v) => (200, v.clone()),
                    None => (400, json!({"error":"RecordNotFound"})),
                },
                "/xrpc/com.atproto.repo.uploadBlob" => {
                    let png = req
                        .headers()
                        .iter()
                        .any(|h| h.field.equiv("Content-Type") && h.value.as_str() == "image/png");
                    counts[usize::from(png)].fetch_add(1, SeqCst);
                    assert_eq!(body, if png { &b"png!"[..] } else { &b"abc"[..] });
                    (200, json!({"blob": if png { &image } else { &audio }}))
                }
                "/xrpc/com.atproto.repo.createRecord" => {
                    let v: Value = serde_json::from_slice(&body).unwrap();
                    // The cover reaches the PDS before any record refers to it.
                    assert_eq!(counts[1].load(SeqCst), 1);
                    assert_eq!(v["record"]["imageBlob"], image);
                    let key = v["rkey"].as_str().unwrap();
                    let uri = format!("at://{did}/{}/{key}", v["collection"].as_str().unwrap());
                    let cid = "bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku";
                    records.insert(
                        key.to_owned(),
                        json!({"uri":uri,"cid":cid,"value":v["record"]}),
                    );
                    (200, json!({"uri":uri,"cid":cid}))
                }
                "/xrpc/com.atproto.sync.getBlob" => {
                    let data = if query["cid"] != cover_cid.as_str() {
                        "abc"
                    } else if bad.load(SeqCst) {
                        "png?"
                    } else {
                        "png!"
                    };
                    req.respond(Response::from_string(data)).unwrap();
                    continue;
                }
                _ => panic!("unexpected URL {url}"),
            };
            req.respond(Response::from_string(data.to_string()).with_status_code(status))
                .unwrap();
        }
    });
    run(&p, tmp.path(), &reader, Some(&writer)).await?;
    // Two tracks and an album refer to the cover. It is sent once.
    assert_eq!(uploads[0].load(SeqCst), 2);
    assert_eq!(uploads[1].load(SeqCst), 1);
    run(&p, tmp.path(), &reader, Some(&writer)).await?;
    run::<NoWrites>(&p, tmp.path(), &reader, None).await?;
    assert_eq!(uploads[0].load(SeqCst) + uploads[1].load(SeqCst), 3);
    corrupt.store(true, SeqCst);
    let error = run::<NoWrites>(&p, tmp.path(), &reader, None)
        .await
        .unwrap_err();
    assert!(format!("{error:#}").starts_with("cover"), "{error:#}");
    stop.store(true, SeqCst);
    task.join().unwrap();
    Ok(())
}

#[test]
fn oauth_session_store_is_plan_local() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let _store = oauth_store(tmp.path())?;
    let path = tmp.path().join(SESSION);
    assert!(path.is_file());
    assert_eq!(fs::read_to_string(&path)?, "{}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(path)?.permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    Ok(())
}
