#!/bin/bash
# Host CI: format-check, clippy, build and test for the workspace members
# (usbpd, usbpd-traits). Runs without the examples/embassy submodule.
set -euo pipefail

# rustfmt unstable options (rustfmt.toml: group_imports, imports_granularity)
# only exist on nightly.
cargo +nightly fmt --check

cargo clippy --workspace
# Also compiles everything a separate `cargo build` would.
cargo test --workspace
# Users without EPR (sources and sinks up to 100 W) get another set of code paths.
cargo test -p usbpd --no-default-features

# Test building some feature combinations.
pushd usbpd
cargo build --features serde,log
cargo build --features serde,defmt
popd