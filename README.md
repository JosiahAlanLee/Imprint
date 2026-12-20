# Imprint

Build a self-hosted release from a folder of masters. The CLI works offline
for import, preview, local verification and static export. No account, telemetry,
content classification, loudness targets or network approval in the export path.

## First release

Install stable Rust and FFmpeg with ffprobe and libmp3lame. From this checkout:

```sh
cargo install --path . --locked
imprint import ./masters
# Edit ./masters/imprint.json before publishing
imprint verify ./masters
imprint export ./masters ./site-v1
imprint audit ./site-v1
```

Use a dedicated directory of trusted local audio. Import reads regular files
at the top level in filename order (zero-pad track numbers). Supported extensions
are WAV, FLAC, AIF, AIFF, MP3, OGG, Opus, M4A and AAC. The first track supplies
album metadata. Check the artist and title fields, especially filename fallbacks.
Edit title, artist, notes and catalogue_number, and reorder or remove entries in
tracks. Leave file, seconds and master intact. Cover art, tags and track
descriptions are optional and start empty. See [Cover art, tags and
descriptions](#cover-art-tags-and-descriptions). Import refuses to replace the
manifest. For a new master, keep the old release and import a new directory.

Open site-v1/index.html locally. Deploy only the generated directory to a
static host you control. It contains a single release page, downloadable
320 kb/s stereo MP3s and checksums.json. All displayed text and audio are
public once deployed. Original files, comments, embedded artwork, source
paths and private manifests stay local. FFmpeg selects the first audio stream
and downmixes multichannel material. Audition before deployment. Preserve
masters separately, especially for spatial or ultrasonic work.

Export stages a fresh directory under the destination parent. Use a new
destination each time. Keep a trusted copy of checksums.json. Audit checks
listed files against it, without authenticating the list or detecting extra files.

## Cover art, tags and descriptions

All three are optional fields in imprint.json.

- **cover** names a PNG or JPEG in the album folder, for example
  `"cover": "front.jpg"`. Export re-encodes it as cover.png or cover.jpg with
  no EXIF, GPS position, text chunks or timestamps, shows it at the top of the
  page and lists it in checksums.json. It must come out under 10 MB. The
  original image stays local.
- **description** on a track is up to 5000 bytes of plain text. Line breaks are
  kept. It appears under the track on the page.
- **tags** on the release apply to every track that has none of its own. A
  track takes at most 20 tags of up to 50 bytes each. Tags are not shown on the
  page.

Embedded artwork inside an audio file is still ignored. Only the file named in
cover is used.

## Diagnostics

```sh
imprint inspect ./site-v1/01.mp3
imprint check-blob ./site-v1/01.mp3 pds.example.org did:plc:example
```

Replace the example hostname and DID with your own. The second command uses
curl 7.63+ to request an already public blob via com.atproto.sync.getBlob.
It sends the DID and computed raw CID to that host, never the local file.
An exact byte match requires the same encoding and tags. This does not
establish record ownership, DID resolution, or visibility in any app index.

The independent imprint-diagnostics crate exposes inspect(Read) and
Fingerprint::verify(Read) for streaming raw CIDv1, SHA-256 and length checks.
Record CIDs use a different codec.

## Development

Run `cargo test --locked --workspace` and `cargo fmt --all --check`.
Tests generate temporary audio. The Unix blob test substitutes a local curl
fixture. No external network or credentials are required after dependency download.

## Optional public publishing

Use a trusted folder with an imported and edited release. Replace the example
DID with your own account DID. A handle will not work here.

```sh
imprint plan ./masters did:plc:abcdefghijklmnopqrstuvwx ./release-01
```

Plan checks the DID, album name, titles and artists against the plyr.fm
limits before it encodes anything, so a mistake in imprint.json costs seconds.

Listen to release-01/site/index.html and review release-01/publication.json.
This step uses no network. Keep the whole plan directory for recovery. Only
the site subdirectory is intended for static hosting. The plan captures the
destination DID, titles, artists, album, durations, creation time, stable record
keys and fingerprints for the numbered MP3s and the cover. An empty track artist
inherits the release artist. Each track record carries its description and tags
when present. The cover is attached to every track and to the album. plyr.fm
lower-cases tags and, as of December 2026, reads the cover from track records.
Notes and catalogue number appear on the static site only.

**The next command publishes public audio.** Set PLAN_SHA256 to the 64
hexadecimal characters printed by the preview. The digest checks for changes
since review. It is neither a secret nor a signature. Letter case and
surrounding whitespace are ignored.

```sh
imprint publish ./release-01 --public "$PLAN_SHA256"
```

The CLI verifies every staged file before opening browser OAuth on the same
machine. Jacquard uses a temporary loopback port and holds tokens in memory.
Your provider must support localhost clients and the requested create-only
permissions for fm.plyr.track and fm.plyr.list plus audio/mpeg uploads. A plan
with a cover also asks to upload that one image type.
The authenticated DID must match the plan. No master files are requested.
Plan for one MP3 or the cover, and HTTP buffering, in RAM. Each MP3 must fit 100 MiB and
your PDS may impose a smaller limit. Albums support up to 500 tracks.

Publication is incremental. A track may already be public when a later step
fails. Repeat the **same command and plan** after an interruption. Existing
records must match exactly. Missing records are created, even if previously
deleted, so use the read-only commands below when unsure. A fresh plan makes
new keys and can duplicate a release. There is no automatic rollback. Imprint
only creates records. To add a cover, tags or descriptions to a release that is
already public, edit the records with another tool or publish a new release.

The publisher uploads the cover once, before the first record that refers to
it. It compares upload responses with the planned blob metadata, reads each
record and streams each blob back without credentials, then creates the album
with ordered URI and CID references. It checks album readback too.
These checks trust the PDS for record CIDs and do not verify repository
signatures. Third-party indexing and playback remain separate.

### Read-only follow-up

```sh
imprint verify-published ./release-01 https://pds.example.org
imprint indexed ./release-01
```

Supply your actual HTTPS PDS endpoint. The first command compares public
records and bytes against the saved plan, without needing the audio files.
The second checks exact record URIs returned by plyr.fm. An unconfirmed
result can mean indexing delay, filtering or an API change. Recheck later
without republishing. Neither command performs writes or uses OAuth.

See [plyr.fm records](https://docs.plyr.fm/lexicons/) and
[API migration](https://docs.plyr.fm/developers/migrating/).
Tests exercise a local XRPC server with synthetic data. Browser OAuth and
live writes still require an end-to-end check on a consenting test account.

## License

Imprint is licensed under [BSD-3-Clause](LICENSE).
