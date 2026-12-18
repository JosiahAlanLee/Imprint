# Imprint

Build a self-hosted release from a folder of masters. The CLI works offline
except when you explicitly request a public blob check. No account, telemetry,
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
tracks. Leave file, seconds and master intact. Import refuses to replace the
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
fixture. No network or credentials are required after dependency download.

Next steps are OAuth, explicit publication previews, retriable plyr.fm track
and album writes, and separate reports for PDS readback and AppView indexing.
There is no upload, hosting service, multi-release index or GUI in this build.
