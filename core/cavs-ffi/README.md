# cavs-ffi

The stable C ABI (`cavs_sdk.h`) over `cavs-sdk-core` that the Go, Kotlin and Node SDKs bind to. The surface is coarse on purpose: JSON in, JSON out, and opaque handles for long-running jobs, so the ABI stays stable while the Rust internals change. Building it produces `libcavs_sdk` (`.so`, `.dylib`, `.dll`, plus a static library).

Prebuilt libraries with the header ship in every [release](https://github.com/Bit-Lake-Lab/cavs/releases/latest) as `cavs-sdk-native-<version>-<target>`.

Part of [CAVS](https://bitlakelab.com/cavs) ([source](https://github.com/Bit-Lake-Lab/cavs)). This crate is a
building block: most users want the command-line tools (`cargo install cavs-cli cavs-server
cavs-client`) or a language SDK ([npm](https://www.npmjs.com/package/@bitlakelab/cav-core),
[Maven Central](https://central.sonatype.com/artifact/com.bitlakelab/cav-core),
[Go](https://pkg.go.dev/github.com/Bit-Lake-Lab/cavs/sdks/go/v2)).

## Use

```toml
[dependencies]
cavs-ffi = "2"
```

Requires Rust 1.99.1 or newer. API reference: [docs.rs/cavs-ffi](https://docs.rs/cavs-ffi).

## Documentation

- [SDK_NATIVE_ABI.md](https://github.com/Bit-Lake-Lab/cavs/blob/main/docs/SDK_NATIVE_ABI.md): every function, memory ownership, threading and versioning

## License

Apache-2.0, see [LICENSE](https://github.com/Bit-Lake-Lab/cavs/blob/main/LICENSE).
