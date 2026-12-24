# Contributing to RUSTA

Thank you for contributing to **RUSTA** (Rust Utility for Statistical and Tabular Analysis).

## Development Setup

```bash
cargo build
cargo test
```

## Pull Request Workflow

1. Create a branch from `main` (for example `feat/...`, `fix/...`, or `docs/...`).
2. Keep changes focused and well-scoped.
3. Run `cargo test` and check formatting/linting if you modified Rust code:
   ```bash
   cargo fmt --check
   cargo clippy
   ```
4. Open a pull request using the PR template and request a review if collaborating.
