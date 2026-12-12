# The native (GPUI) app. The Wails app still builds with `wails3 dev` /
# `wails3 build` (Taskfile.yml).
#
#   just build   build everything the native app needs
#   just dev     build, then run the dev build

target := "native/target/debug"

# List the recipes.
default:
    @just --list

# Build the native app, relay-term-host and relay-core (the Go backend).
build:
    go build -tags core -o {{target}}/relay-core .
    cd native && cargo build

# Build, then run the dev build. Quitting (⌘Q) also ends its shells.
dev: build
    {{target}}/relay-native

# Run the native tests: the app, relay-term-host and term-proto.
test:
    cd native && cargo test --workspace
