# cavs-plan

Offline reconstruction plans (`.cavsplan`): a deterministic, self-verifying description of how to turn an old build (one artifact or a directory tree) into a new one, with COPY ranges that reuse old bytes, INLINE data for what changed, and directory metadata. A plan is produced from the new build and the old build's `.cavssig`, without the old bytes; a portable plan carries its payload, so `cavs apply` rebuilds the new version offline.

Part of [CAVS](https://bitlakelab.com/cavs) ([source](https://github.com/Bit-Lake-Lab/cavs)). This crate is a
building block: most users want the command-line tools (`cargo install cavs-cli cavs-server
cavs-client`) or a language SDK ([npm](https://www.npmjs.com/package/@bitlakelab/cav-core),
[Maven Central](https://central.sonatype.com/artifact/com.bitlakelab/cav-core),
[Go](https://pkg.go.dev/github.com/Bit-Lake-Lab/cavs/sdks/go/v2)).

## Use

```toml
[dependencies]
cavs-plan = "2"
```

Requires Rust 1.99.1 or newer. API reference: [docs.rs/cavs-plan](https://docs.rs/cavs-plan).

## Documentation

- [CAVSPLAN_FORMAT.md](https://github.com/Bit-Lake-Lab/cavs/blob/main/docs/CAVSPLAN_FORMAT.md): the format
- [OFFLINE_TOOLKIT.md](https://github.com/Bit-Lake-Lab/cavs/blob/main/docs/OFFLINE_TOOLKIT.md): the offline toolkit

## License

Apache-2.0, see [LICENSE](https://github.com/Bit-Lake-Lab/cavs/blob/main/LICENSE).
