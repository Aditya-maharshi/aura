# Contributing to AURA

## License Notice

AURA is **proprietary software (All Rights Reserved)** made publicly visible for portfolio, showcase, and code-review purposes. It is not open source. Please read [LICENSE](./LICENSE) before using or submitting any material.

Unsolicited external pull requests are generally not accepted without prior written agreement. Bug reports, architectural feedback, and security reports are welcome.

## Development Workflow (Invited Contributors)

1. Create a focused branch from `main` (for example, `fix/<topic>` or `feat/<topic>`).
2. Follow [Conventional Commits](https://www.conventionalcommits.org/) (`feat:`, `fix:`, `chore:`, `docs:`, `ci:`).
3. Keep changes scoped and avoid mixing refactoring with feature changes.
4. Run all local checks before opening a pull request:
   - `cargo fmt --all -- --check`
   - `cargo clippy --workspace --all-targets -- -D warnings`
   - `cargo test --workspace`
   - `cd frontend && npm ci && npm run lint && npm run build`
5. Never commit `.env` files, API keys, or credentials.

## Security

Please report security issues privately as described in [SECURITY.md](./SECURITY.md).
