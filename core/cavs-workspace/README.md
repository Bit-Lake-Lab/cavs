# cavs-workspace

A local app / depot / branch / build workspace for CAVS: apps own depots, builds snapshot depots and branches point at builds, all as local metadata. There are no accounts and no remote service; promotion and rollback are atomic file writes.

Part of [CAVS](https://bitlakelab.com/cavs) ([source](https://github.com/Bit-Lake-Lab/cavs)). This crate is a
building block: most users want the command-line tools (`cargo install cavs-cli cavs-server
cavs-client`) or a language SDK ([npm](https://www.npmjs.com/package/@bitlakelab/cav-core),
[Maven Central](https://central.sonatype.com/artifact/com.bitlakelab/cav-core),
[Go](https://pkg.go.dev/github.com/Bit-Lake-Lab/cavs/sdks/go/v2)).

## Use

```toml
[dependencies]
cavs-workspace = "2"
```

Requires Rust 1.99.1 or newer. API reference: [docs.rs/cavs-workspace](https://docs.rs/cavs-workspace).

## Documentation

- [DEPOTS_BRANCHES_WORKSPACE.md](https://github.com/Bit-Lake-Lab/cavs/blob/main/docs/DEPOTS_BRANCHES_WORKSPACE.md): the workspace model

## License

Apache-2.0, see [LICENSE](https://github.com/Bit-Lake-Lab/cavs/blob/main/LICENSE).
