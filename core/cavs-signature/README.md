# cavs-signature

The CAVS signature format (`.cavssig`): a compact description of an old artifact or directory tree (layout, sizes and per-block hashes) so that a new version can be compared against it without the old content. BLAKE3-256 is the only identity hash; the weak rolling hash is a prefilter only.

Part of [CAVS](https://bitlakelab.com/cavs) ([source](https://github.com/Bit-Lake-Lab/cavs)). This crate is a
building block: most users want the command-line tools (`cargo install cavs-cli cavs-server
cavs-client`) or a language SDK ([npm](https://www.npmjs.com/package/@bitlakelab/cav-core),
[Maven Central](https://central.sonatype.com/artifact/com.bitlakelab/cav-core),
[Go](https://pkg.go.dev/github.com/Bit-Lake-Lab/cavs/sdks/go/v2)).

## Use

```toml
[dependencies]
cavs-signature = "2"
```

Requires Rust 1.99.1 or newer. API reference: [docs.rs/cavs-signature](https://docs.rs/cavs-signature).

## Documentation

- [SIGNATURE_FORMAT.md](https://github.com/Bit-Lake-Lab/cavs/blob/main/docs/SIGNATURE_FORMAT.md): the wire format

## License

Apache-2.0, see [LICENSE](https://github.com/Bit-Lake-Lab/cavs/blob/main/LICENSE).
