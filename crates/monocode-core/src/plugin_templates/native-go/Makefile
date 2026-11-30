# Builds one binary per target into bin/<target>/, the paths
# socode-plugin.json names. The binaries are what SOCode runs, so commit
# them (or publish them as release assets).
NAME := {{id}}
PKG := ./cmd/plugin

.PHONY: all clean
all:
	GOOS=darwin GOARCH=arm64 go build -o bin/darwin-arm64/$(NAME) $(PKG)
	GOOS=darwin GOARCH=amd64 go build -o bin/darwin-x64/$(NAME) $(PKG)
	GOOS=linux GOARCH=arm64 go build -o bin/linux-arm64/$(NAME) $(PKG)
	GOOS=linux GOARCH=amd64 go build -o bin/linux-x64/$(NAME) $(PKG)

clean:
	rm -rf bin
