# CAVS Go SDK

Idiomatic Go bindings for CAVS. The SDK loads the same compiled Rust core
the CAVS CLI uses through a stable C ABI (via cgo) — it does not shell out
to the CLI.

## Requirements

- Go 1.21+
- A C toolchain (cgo enabled)
- The native library `libcavs_sdk.{so,dylib}`. The package's cgo directives cover Linux and
  macOS (x86_64, arm64); Windows needs your own `CGO_LDFLAGS`.

Docs: [bitlakelab.com/cavs/sdk-go](https://bitlakelab.com/cavs/sdk-go).

## Install

```sh
go get github.com/Bit-Lake-Lab/cavs/sdks/go/v2@v2.2.0
```

```go
import "github.com/Bit-Lake-Lab/cavs/sdks/go/v2/cavs"
```

The module ships the C header but not the native library. Download
`cavs-sdk-native-v2.2.0-<target>` from the [release](https://github.com/Bit-Lake-Lab/cavs/releases/tag/v2.2.0)
(Linux needs glibc 2.38+), extract it, and point cgo at it:

```sh
export CGO_LDFLAGS="-L/opt/cavs-sdk -Wl,-rpath,/opt/cavs-sdk"
# macOS: also run once, so the binary finds the library through its rpath
install_name_tool -id @rpath/libcavs_sdk.dylib /opt/cavs-sdk/libcavs_sdk.dylib
```

## Building the native library

From a source checkout of this directory (needs Rust 1.89+):

```sh
make native   # builds cavs-ffi (release) and stages the lib + header
make test     # make native, then `go test ./...`
```

`make native` compiles `core/cavs-ffi` in the Rust workspace and copies the
platform library plus `cavs_sdk.h` into `cavs/native/`.

## Quickstart

```go
package main

import (
	"context"
	"fmt"

	"github.com/Bit-Lake-Lab/cavs/sdks/go/v2/cavs"
)

func main() {
	client, err := cavs.New()
	if err != nil {
		panic(err)
	}
	defer client.Close()

	preview, err := client.Preview(context.Background(), cavs.PreviewRequest{
		OldPath: "Build_v1",
		NewPath: "Build_v2",
		Policy:  cavs.PolicyBalanced,
	})
	if err != nil {
		panic(err)
	}
	fmt.Println("Recommended route:", preview.RecommendedRoute)
}
```

## API

`Client` exposes `Analyze`, `PackDirectory`, `Preview`, `CreatePlan`,
`ApplyPlan`, `VerifyInstall`, `Benchmark`, `EstimateSavings` and `FetchStatic`. Every
method takes a `context.Context` (cancellation propagates to the native
job) and accepts `cavs.WithProgress(fn)` to stream `ProgressEvent`s.

Errors are `*cavs.Error` carrying a stable `Code` (e.g.
`cavs.CodePathNotFound`); use `cavs.IsCode(err, code)` to branch.

## Examples

Runnable examples live in [`examples/`](examples/). `examples/quickstart`
generates two synthetic builds and walks the full lifecycle (analyze → preview
→ createPlan → applyPlan → estimateSavings) with zero setup:

```sh
make native
go run ./examples/quickstart
```

See [`examples/README.md`](examples/README.md) for the full list.

## CI/CD example

```yaml
name: CAVS Preview
on: [push]
jobs:
  preview:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - uses: actions/setup-go@v5
        with: { go-version: stable }
      - run: make -C sdks/go test
```

## License

Apache-2.0, see [LICENSE](https://github.com/Bit-Lake-Lab/cavs/blob/main/LICENSE).
