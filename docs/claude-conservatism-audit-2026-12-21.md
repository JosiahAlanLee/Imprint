# Claude conservatism audit: Imprint

Date: 2026-12-21

## Scope

Pattern-based review of selected Claude-touched metadata, cover parsing, and publication code. This was not exhaustive. Recommendations only; no source files were changed.

## Findings

### Simplification candidate: build the metadata index once

[src/main.rs](https://github.com/JosiahAlanLee/Imprint/blob/14648e7226f2ca039209d429b7f9cdee466a92e4/src/main.rs) validates every metadata identity at lines 87-110, then repeats lookup at lines 125-132 with a "disappeared" error that is impossible without concurrent mutation. Build an index or map once and reuse it. Preserve the all-or-nothing overlay and every identity check.

### Intentional safeguards to keep

- `deny_unknown_fields` at lines 58 and 72 of [src/main.rs](https://github.com/JosiahAlanLee/Imprint/blob/14648e7226f2ca039209d429b7f9cdee466a92e4/src/main.rs) prevents misspelled or unsupported metadata from being silently accepted.
- [src/cover.rs](https://github.com/JosiahAlanLee/Imprint/blob/14648e7226f2ca039209d429b7f9cdee466a92e4/src/cover.rs), lines 68-70, documents deliberately fail-closed PNG/JPEG parsing. This protects privacy and should stay.
- [src/publish.rs](https://github.com/JosiahAlanLee/Imprint/blob/14648e7226f2ca039209d429b7f9cdee466a92e4/src/publish.rs), lines 308-324, gates publication on digest and asset verification. Strict metadata and publication checks prevent text from being attached to the wrong master; no blanket removal is recommended.

## Verification

Documentation-only report. No build or test suite was run, and no source file was changed.
