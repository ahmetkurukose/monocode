# {{name}}

A SOCode `native` plugin in Go, built on the Go SDK (`socode-plugin-go`).

- `socode-plugin.json` declares the command `hello`, the status item
  `status`, and one binary per target under `bin/`.
- `cmd/plugin/main.go` registers the command handler and runs the protocol
  over stdin/stdout.
- `go.mod` needs a `replace` line pointing at the SDK until it is
  published; see the comment in it.

Build, then develop against the running app:

    make
    monocode-gpui plugin validate .
    monocode-gpui plugin dev watch .

`validate` reports the binaries as missing until `make` has run.
