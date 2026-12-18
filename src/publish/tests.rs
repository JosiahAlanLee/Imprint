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
        tracks: vec![Item {
            title: "One".into(),
            artist: "Test".into(),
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
