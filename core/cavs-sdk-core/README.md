# cavs-sdk-core

The operation engine shared by the C ABI (`cavs-ffi`) and the language SDKs: `analyze`, `preview`, `packDirectory`, `createPlan`, `applyPlan`, `verifyInstall`, `benchmark`, `estimateSavings` and `fetchStatic`, behind a JSON-in, JSON-out envelope with a stable error model.

Part of [CAVS](https://bitlakelab.com/cavs) ([source](https://github.com/Bit-Lake-Lab/cavs)). This crate is a
building block: most users want the command-line tools (`cargo install cavs-cli cavs-server
cavs-client`) or a language SDK ([npm](https://www.npmjs.com/package/@bitlakelab/cav-core),
[Maven Central](https://central.sonatype.com/artifact/com.bitlakelab/cav-core),
[Go](https://pkg.go.dev/github.com/Bit-Lake-Lab/cavs/sdks/go/v2)).

## Use

```toml
[dependencies]
cavs-sdk-core = "2"
```

Requires Rust 1.99.1 or newer. API reference: [docs.rs/cavs-sdk-core](https://docs.rs/cavs-sdk-core).

## Documentation

- [SDKS.md](https://github.com/Bit-Lake-Lab/cavs/blob/main/docs/SDKS.md): the SDK architecture and the JSON envelope

## License

Apache-2.0, see [LICENSE](https://github.com/Bit-Lake-Lab/cavs/blob/main/LICENSE).
