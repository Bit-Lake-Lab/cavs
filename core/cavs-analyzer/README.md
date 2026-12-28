# cavs-analyzer

Build and update analysis for CAVS: a fixed-chunk update model (a predictive estimate, labelled as such in its reports), pack-file diagnostics (heatmaps, churn, entropy, similarity) and recommendations for patch-friendly build layouts.

Part of [CAVS](https://bitlakelab.com/cavs) ([source](https://github.com/Bit-Lake-Lab/cavs)). This crate is a
building block: most users want the command-line tools (`cargo install cavs-cli cavs-server
cavs-client`) or a language SDK ([npm](https://www.npmjs.com/package/@bitlakelab/cav-core),
[Maven Central](https://central.sonatype.com/artifact/com.bitlakelab/cav-core),
[Go](https://pkg.go.dev/github.com/Bit-Lake-Lab/cavs/sdks/go/v2)).

## Use

```toml
[dependencies]
cavs-analyzer = "2"
```

Requires Rust 1.99.1 or newer. API reference: [docs.rs/cavs-analyzer](https://docs.rs/cavs-analyzer).

## Documentation

- [BUILD_UPDATE_ANALYZER.md](https://github.com/Bit-Lake-Lab/cavs/blob/main/docs/BUILD_UPDATE_ANALYZER.md): the analyzer
- [PACK_FILE_OPTIMIZATION.md](https://github.com/Bit-Lake-Lab/cavs/blob/main/docs/PACK_FILE_OPTIMIZATION.md): pack-file layout

## License

Apache-2.0, see [LICENSE](https://github.com/Bit-Lake-Lab/cavs/blob/main/LICENSE).
