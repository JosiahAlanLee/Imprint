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

The page plays the release in order from one player that stays at the bottom of
the screen, and phones show the track on the lock screen. Where scripts are
blocked, each track keeps an ordinary audio control instead.

Open site-v1/index.html locally. Deploy only the generated directory to a
static host you control. It contains a single release page, downloadable
320 kb/s stereo MP3s and checksums.json. Each MP3 is tagged with its title,
artist, album and track number from imprint.json, carries the cover at up to 1000
pixels, and is saved under a name such as `03 Artist - Title.mp3`. All displayed
text and audio are public once deployed. Original files, their comments and
embedded artwork, source paths and private manifests stay local. FFmpeg selects the first audio stream
and downmixes multichannel material. Audition before deployment. Preserve
masters separately, especially for spatial or ultrasonic work.

Tracks are encoded in parallel, one FFmpeg per CPU core.

Export stages a fresh directory under the destination parent. Use a new
destination each time. Keep a trusted copy of checksums.json. Audit checks
listed files against it, without authenticating the list or detecting extra files.

Exports are cached by default in `ALBUM/.imprint-cache/exports/SHA-256`. The key
binds the verified master fingerprints, all release metadata, cover bytes, the
HTML template, cache format, and FFmpeg/ffprobe versions. A hit still verifies
every master, then checks the entry key, checksums file, and every listed output
before copying only declared assets. Invalid or partial entries are discarded
and rebuilt. The cache is a local convenience, not a security boundary; keep it
private and do not deploy it. Bump the cache format when changing export
semantics. Use a different location or disable both reads and writes when needed:

```sh
imprint export ./masters ./site-v2 --cache ./shared-cache
imprint export ./masters ./site-v3 --no-cache
```

The `exported` JSON event reports `cache` as `miss`, `hit`, or `bypass`; an
invalid entry also emits `cache-invalid` before the rebuild.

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

## Driving Imprint from another program

A front end such as a tracker or editor can run the CLI in place of a person.
Two additions make that practical. Neither changes what a command does.

**Metadata at import.** Write the text the user typed into a JSON file and
pass it with `--meta`:

```sh
imprint import ./masters --meta ./meta.json
```

```json
{
  "title": "Deep Water",
  "artist": "Pattern Loading",
  "cover": "front.png",
  "tags": ["ambient"],
  "tracks": [{ "file": "01.wav", "title": "Descent", "description": "First take." }]
}
```

Every release field is optional. The release takes title, artist,
catalogue_number, notes, cover and tags. Each entry in tracks requires the
source `file` and takes optional title, artist, description and tags. Entries
apply by filename, not array position, and may be a subset or in a different
order. Fields left out keep what the audio files say. An unknown field, an
unknown or duplicate filename, or more entries than tracks is an error, and
nothing is written. Import still refuses to replace a manifest. Metadata from
older positional versions must add each source `file` before it can be reused.
The same limits apply later, at plan.

**Events.** Put `--json` first and each step is reported as one line of JSON:

```sh
imprint --json plan ./masters did:plc:abcdefghijklmnopqrstuvwx ./release-01
```

```
{"event":"encoded","of":1,"track":1}
{"event":"audited","files":2}
{"event":"exported","tracks":1}
{"event":"planned","plan":"./release-01","publication":{...},"sha256":"..."}
```

| Event | Sent by | Fields |
| --- | --- | --- |
| imported | import | tracks, manifest |
| verified | verify | tracks |
| encoded | export, plan | track, of |
| audited | audit, export, plan | files |
| exported | export, plan | tracks, cache (`miss`, `hit`, or `bypass`) |
| cache-invalid | export, plan | message |
| planned | plan | plan, sha256, publication |
| authorizing | publish | did |
| uploading | publish | track, of, bytes |
| record | publish, verify-published | uri, cid |
| complete | publish, verify-published | album |
| indexed | indexed | uri, status, visible |
| error | any | message |

`encoded` events arrive in track order, although tracks are encoded in parallel.

A failure is one error event and a non-zero exit status. During publish the
sign-in library also prints the address to open in a browser as plain text, so
read lines that start with `{` as events and show the rest to the user.
inspect and check-blob print as before.

`--json` does not shorten the publish steps. The digest in the planned event
is the value `publish --public` expects. Show the user the preview and ask
again before passing it on, because publication is public and cannot be undone
from here.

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
machine. Jacquard uses a temporary loopback port and saves the session in
`oauth-session.json` beside the plan so retrying the same plan can resume it
without another browser login. This file contains plaintext OAuth tokens;
keep it private, do not deploy or commit it, and delete it to force a fresh
login. Your provider must support localhost clients and the requested
create-only permissions for fm.plyr.track and fm.plyr.list plus audio/mpeg
uploads. A plan with a cover also asks to upload that one image type.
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
