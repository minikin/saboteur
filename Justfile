# List available recipes
default:
    @just --list

# Check formatting and lints (mirrors CI)
lint:
    cargo fmt --check
    cargo clippy --locked --all-targets -- -D warnings

# Run the tests with coverage, then fail on any function that is complex and untested
test:
    cargo llvm-cov --locked --lcov --output-path target/lcov.info
    cargo crap --lcov target/lcov.info --threshold 15 --fail-above

# Everything to run before a push
dev: lint test
