# cavs-rebuild-plan

Hybrid reconstruction planning for CAVS: one plan that rebuilds an artifact from every available source, namely chunks in the local cache, verified ranges of the previously installed version, and chunks fetched from the network. Planning is deterministic, and plans serialize to JSON.

Part of [CAVS](https://bitlakelab.com/cavs) ([source](https://github.com/Bit-Lake-Lab/cavs)). This crate is a
building block: most users want the command-line tools (`cargo install cavs-cli cavs-server
cavs-client`) or a language SDK ([npm](https://www.npmjs.com/package/@bitlakelab/cav-core),
[Maven Central](https://central.sonatype.com/artifact/com.bitlakelab/cav-core),
[Go](https://pkg.go.dev/github.com/Bit-Lake-Lab/cavs/sdks/go/v2)).

## Use

```toml
[dependencies]
cavs-rebuild-plan = "2"
```

Requires Rust 1.99.1 or newer. API reference: [docs.rs/cavs-rebuild-plan](https://docs.rs/cavs-rebuild-plan).

## Documentation

- [HYBRID_RECONSTRUCTION.md](https://github.com/Bit-Lake-Lab/cavs/blob/main/docs/HYBRID_RECONSTRUCTION.md): hybrid reconstruction

## License

Apache-2.0, see [LICENSE](https://github.com/Bit-Lake-Lab/cavs/blob/main/LICENSE).
