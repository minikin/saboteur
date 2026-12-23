# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

First version: `saboteur baseline` and `saboteur check`, with example configs for Rust, TypeScript, Python and Go.
Saboteur and cargo-crap are required checks on its own pull requests.

### Added

- `saboteur advise` shows the LLM your tests, and lists the bugs they miss. It never fails a change.
- `--jobs` tests several mutants at once, each in its own clone. The default is 1.
- Up to four calls to the generator run at the same time when a change needs more than one.
- `saboteur guide` prints a guide for coding agents that matches the installed version and needs no network.
