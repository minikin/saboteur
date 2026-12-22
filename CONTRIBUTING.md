# Contributing to saboteur

Saboteur decides if other people's changes may land, so a wrong `PASS` is the worst bug it can have. When a run cannot prove something, it must end in `BLOCKED`.

- **Bug fix.** Write the failing test first, then the smallest change that makes it pass.
- **New feature.** Open an issue first and describe the problem. A new language or test runner should need only config. Code for one language is the exception.

Run `just dev` before you push. It needs `just`, `cargo-llvm-cov` and `cargo-crap`, and it checks the format, Clippy, the tests and the CRAP score (15 at most).

`tests/check.rs` runs the binary on a small shell project with a scripted generator. Add a test there for every new verdict or failure. Rules on lines, plans and verdicts also have `proptest` properties next to the code. No test needs a real LLM.
