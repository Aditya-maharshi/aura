# Changelog

All notable changes to AURA are documented in this file.

## [Unreleased]

### Added
- Standalone `migrations/0001_init.sql` in workspace root so `aura-core` (`sqlx::migrate!`) and Docker builds succeed without external private repositories.
- `SECURITY.md`, `CONTRIBUTING.md`, `CHANGELOG.md`, `.github/dependabot.yml`, `.github/PULL_REQUEST_TEMPLATE.md`, and `.github/ISSUE_TEMPLATE/bug_report.md`.
- Complete environment variable documentation in `.env.example` covering `apps/api`, `apps/agent`, and `frontend`.

### Changed
- Replaced hand-rolled XOR loop in `apps/agent/src/server.rs` with `subtle::ConstantTimeEq` for constant-time `x-internal-key` verification.
- Updated `.github/workflows/ci.yml` to run standalone without requiring `AURA_INTERNAL_TOKEN`, checking `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, and frontend `lint` + `build`.
- Upgraded `README.md` with architecture diagram, API overview, setup guide, and known limitations.

## [0.1.0] - 2026-12-27

### Added
- **TG5 (`351eae8`):** Provider fault-injection tests, multi-stage non-root `Dockerfile.api` and `Dockerfile.agent`, `.dockerignore`, and GitHub Actions CI workflow.
- **TG4 (`1cc1092`):** Live transcript display, session/turn persistence (`interrupted` flag), internal C2 agent server (`x-internal-key`), transcript/summary/agent endpoints, and Gemini post-call summary generation with retry UI.
- **TG3 (`186bafa`):** Multi-speaker per-track Deepgram Flux STT streams, room-level turn ordering, bounded 12-turn context, LiveKit data-channel events (`agent.state`, `transcript.*`, `agent.ask`, `agent.mute`), and Ask/Mute AURA UI controls.
- **TG2 (`ba8b94b`, `4f28a06`, `83b18d0`):** `crates/core` Argon2id auth, HS256 session cookies, SQLx pool & migrations, transactional room creation, row-locked 3-human invite joins, consent storage, LiveKit JWT minting, and Next.js App Router frontend.
- **TG1 (`985fd15`, `33fda37`, `9dea148`, `5a917bd`):** Cargo workspace scaffold, LiveKit room join and audio subscription, Deepgram Flux WebSocket STT adapter with bounded queues, Gemini SSE LLM + `SentenceChunker` + Deepgram Aura-2 TTS pipeline, barge-in cancellation, and pre-playback retry-once policy.
