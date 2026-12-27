# Everything CI builds: host checks and the firmware examples (needs the embassy submodule)
build:
    .github/ci/build.sh

# Workspace tests; `just test --changed` tests only what changed against main
test *flags:
    {{ if flags == "--changed" { "changedtests run" } else { just_executable() + " test-all " + flags } }}

# All workspace tests: nextest, then the doctests
test-all:
    cargo nextest run --workspace
    cargo test --workspace --doc

# Kani proofs that no received frame makes the message parser panic, with and without EPR (needs cargo-kani, 5 GB RAM)
prove:
    cargo kani -p usbpd -Z stubbing --output-format terse
    cargo kani -p usbpd -Z stubbing --output-format terse --no-default-features

# Nightly rustfmt check (rustfmt.toml uses nightly options) and clippy without warnings
lint:
    cargo +nightly fmt --all -- --check
    cargo clippy --workspace --all-targets -- -D warnings
