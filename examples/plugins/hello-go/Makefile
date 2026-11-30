# Builds Hello Go for every target its manifest lists, into bin/.
# Needs Go 1.22 or newer; the SDK comes from ../../../sdk/go (see go.mod).

TARGETS := darwin-arm64 darwin-x64 linux-x64 linux-arm64
BINARIES := $(TARGETS:%=bin/hello-go-%)
GOFLAGS_BUILD := -trimpath -ldflags="-s -w"

goos = $(word 1,$(subst -, ,$(1)))
goarch = $(if $(filter x64,$(word 2,$(subst -, ,$(1)))),amd64,arm64)

.PHONY: all clean test $(BINARIES)

all: $(BINARIES)

$(BINARIES): bin/hello-go-%:
	CGO_ENABLED=0 GOOS=$(call goos,$*) GOARCH=$(call goarch,$*) go build $(GOFLAGS_BUILD) -o $@ .

test:
	cd ../../../sdk/go && go test ./...

clean:
	rm -rf bin
