# cavs-fetch

The embeddable serverless install and update engine for CAVS: plan the missing set locally, download chunks by hash from a static export (S3, R2, a CDN or a folder, made with `cavs store export --static-plans`) and reconstruct large builds, with progress and cancellation. It is the library behind `cavs-client fetch-static` and the SDKs' `fetchStatic`.

Part of [CAVS](https://bitlakelab.com/cavs) ([source](https://github.com/Bit-Lake-Lab/cavs)). This crate is a
building block: most users want the command-line tools (`cargo install cavs-cli cavs-server
cavs-client`) or a language SDK ([npm](https://www.npmjs.com/package/@bitlakelab/cav-core),
[Maven Central](https://central.sonatype.com/artifact/com.bitlakelab/cav-core),
[Go](https://pkg.go.dev/github.com/Bit-Lake-Lab/cavs/sdks/go/v2)).

## Use

```toml
[dependencies]
cavs-fetch = "2"
```

Requires Rust 1.99.1 or newer. API reference: [docs.rs/cavs-fetch](https://docs.rs/cavs-fetch).

## Documentation

- [EMBEDDABLE_FETCH.md](https://github.com/Bit-Lake-Lab/cavs/blob/main/docs/EMBEDDABLE_FETCH.md): the library
- [SERVERLESS_DELIVERY.md](https://github.com/Bit-Lake-Lab/cavs/blob/main/docs/SERVERLESS_DELIVERY.md): serverless delivery

## License

Apache-2.0, see [LICENSE](https://github.com/Bit-Lake-Lab/cavs/blob/main/LICENSE).
