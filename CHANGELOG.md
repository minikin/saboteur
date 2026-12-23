# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

First version: `saboteur baseline` and `saboteur check`, with example configs for Rust, TypeScript, Python and Go.
Saboteur and cargo-crap are required checks on its own pull requests.

### Added

- `saboteur guide` prints a guide for coding agents that matches the installed version and needs no network.

### Fixed

- An empty command in `setup`, `check` or `normalize` is now a config error with exit code 2. It used to be accepted, and a run that reached it ended in `BLOCKED`.
- `{package}` now names the exact Cargo package. A dependency with the same name used to end the run in `BLOCKED`.
