# List available recipes
default:
    @just --list

# Check formatting and lints
lint:
    cargo fmt --check
    cargo clippy --locked --all-targets -- -D warnings

# Run all tests
test:
    cargo nextest run --locked

# Run the tests with coverage and fail on any function with a CRAP score above 15
crap:
    cargo llvm-cov nextest --locked --lcov --output-path target/lcov.info
    cargo crap --lcov target/lcov.info --threshold 15 --fail-above --exclude 'fuzz/**'

# Everything to run before a push. `crap` runs the tests
dev: lint crap

# Test the committed changes of this branch with saboteur, built from the base so a change cannot approve itself
mutants base="refs/remotes/origin/main":
    #!/usr/bin/env bash
    set -euo pipefail
    base=$(git merge-base '{{ base }}' HEAD)
    cargo install --quiet --locked --git "file://$PWD" --rev "$base" --root target/saboteur saboteur
    target/saboteur/bin/saboteur check --base "$base" --head HEAD --plan mutants.json --out target/saboteur/report.json

# Build all fuzz targets. This needs neither nightly Rust nor cargo-fuzz
fuzz-build:
    cargo build --locked --manifest-path fuzz/Cargo.toml

# Fuzz one reader: diff, rust_code, test_report or generator. Needs nightly Rust and cargo-fuzz
fuzz target seconds="60":
    mkdir -p fuzz/corpus/{{ target }} fuzz/seeds/{{ target }}
    cargo +nightly fuzz run --no-cfg-fuzzing {{ target }} fuzz/corpus/{{ target }} fuzz/seeds/{{ target }} -- \
        -max_total_time={{ seconds }} -max_len=2000 -dict=fuzz/words.dict
