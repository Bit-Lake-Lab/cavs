# Serverless / CDN-only delivery (v1.4.0)

CAVS can deliver updates with **no running `cavs-server`**. You export a
release once as an immutable, self-describing static tree and upload it to any
object store or static host; clients plan their own fetch and download only
the chunks they lack, over concurrent HTTP Range requests, verified end to
end. This is the cheapest way to ship: `−99%`-class incremental updates with
zero delivery infrastructure to run.

## The static tree

`cavs store export --static-plans` writes a deterministic tree from a
packfile-layout store:

```text
dist/
  chunks/packs/<ab>/<id>.cavspack        immutable, content-addressed
  chunks/indexes/<ab>/<id>.cavsindex     immutable
  assets/<name>/record.json              release ledger
  assets/<name>/manifest.json            reconstruction structure (v1.4.0)
  assets/<name>/chunk-map.json           hash → pack + absolute byte range
```

Two files make the tree self-sufficient for a serverless client:

- **`manifest.json`** — the runtime manifest (tracks/files and their ordered
  chunk hashes): *what to reconstruct and in what order*.
- **`chunk-map.json`** — for every chunk: its pack file, `pack_offset_abs`
  (the absolute byte offset for a Range request), `len_stored`, `len_raw` and
  `flags` (zstd or not): *where each chunk is and how to decode it*.

Both are plain JSON; nothing about the packfile format leaks to the client.

### Chunks kept as deltas

A chunk that resembles one already in the store is kept as a delta against it
(bit 11 of `flags`), and its entry names that chunk in `base`. The stored bytes
are a 37-byte header (base hash, depth of the chain, length of the chunk
compressed alone, `u32` LE) and a zstd frame that takes the base's raw bytes as
its prefix. The map lists the bases too, down to a chunk that stands alone, so
a client that lacks one has where to get it. The result is checked against its
hash like any other chunk.

A client that already has the base downloads only the difference. A client
installing from nothing downloads a little more than without deltas: a delta is
kept only when it is at most half the chunk, and a chain has at most eight.
On eight releases of a source tree (133 MB of tar files) the packs went from
33.6 MB to 6.0 MB, an update from 4.33 MB to 0.46 MB, and an install from
nothing from 4.93 MB to 5.46 MB. Compressed or encrypted content gains nothing.

`cavs-server` rebuilds a delta before sending it, so its clients need not know.

### Recompressed chunks

`cavs store recompress` may leave two more forms, each alone in `flags`:

- **bit 12**, a JPEG image: a byte that says whether the image's two opening
  bytes were added to code it, and a Lepton stream.
- **bit 13**, uncompressed audio: a layout byte (bit 0, samples of 3 bytes
  rather than 2; bit 1, two channels rather than one; bit 2, big-endian; bits 3
  and up, how many bytes come before the first whole sample), a byte with the
  length of the tail, the bytes before the first sample, the tail, and a FLAC
  stream with no metadata but STREAMINFO. The chunk is the first bytes, the
  samples and the tail, in that order.

Both are checked against the chunk's hash, and `cavs-server` rebuilds them for
its clients too. A client that does not know a bit has to refuse the chunk.

## Publish

```sh
# 1. Package the build and ingest into a packfile-layout store
cavs pack-dir ./Build --profile auto -o build.cavs
cavs store ./store add app build.cavs --storage packfiles

# 2. (later versions) ingest each new build; shared chunks are stored once
cavs store ./store add game_v2 build_v2.cavs

# 3. Export the static tree and upload it
cavs store ./store export --out ./dist --static-plans
aws s3 sync ./dist s3://your-bucket/         # or rclone / gh-pages / nginx docroot
```

The exported tree is immutable and content-addressed, so it is ideal behind a
CDN: every object can be cached forever (`Cache-Control: immutable`).

## Install and update — no server

```sh
# Cold install (downloads the whole build once)
cavs-client fetch-static https://cdn.example.com/dist app \
  -o ./install --cache ./cache --connections 8

# Later: update to the new version reusing the cache — only changed chunks
cavs-client fetch-static https://cdn.example.com/dist app \
  -o ./install --cache ./cache --connections 8
```

`base` may be an `http(s)://` URL (Range GETs) or a local directory (slice
reads, for offline mirrors). The client:

1. fetches `manifest.json` + `chunk-map.json`,
2. computes the missing set against the persistent content-addressable cache,
3. downloads only the missing chunks — concurrently, `--connections` at a time
   — Range-reading each from its pack, decompressing if flagged, and verifying
   its BLAKE3 before caching it,
4. reconstructs the output files from the cache (`.part` → verify → atomic
   rename; a torn file is never promoted).

Signed releases are enforced with `--pubkey <hex|file>` exactly as with the
online client.

## Programmatic / embedded

The same engine is a library (`cavs-fetch`) and an SDK operation
(`fetchStatic` in Go/Kotlin/Node) and is what the Unity and Unreal plugins
call to self-update in-process — see
[docs/EMBEDDABLE_FETCH.md](EMBEDDABLE_FETCH.md).

## When to use which path

| | Static / serverless (`fetch-static`) | Online (`fetch`, session/batch) |
|---|---|---|
| Infrastructure | none — any static host | a running `cavs-server` |
| Best transport | CDN edge cache per chunk | single smart origin |
| Server-side pack read-coalescing | n/a (client Range-reads) | yes (170× fewer reads) |
| Parallel downloads | always | opt-in `--connections N` |

Both deliver the same incremental egress; they differ in where the work runs.
For a single packfile origin without a CDN, the online path's coalescing is
more read-efficient; behind a CDN, the serverless path is simpler and cheaper.
