## Summary

Describe what this change does and why.

## Scope

- [ ] `apps/api`
- [ ] `apps/agent`
- [ ] `crates/core`
- [ ] `crates/providers`
- [ ] `frontend`
- [ ] `migrations` / `infra` / `docs`

## Verification

- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo test --workspace`
- [ ] `cd frontend && npm run lint && npm run build`

## Security Checklist

- [ ] No hardcoded secrets, API keys, or `.env` files committed
- [ ] Auth / room membership checks preserved
- [ ] No secret values logged in plaintext
