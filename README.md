# AURA

Real-time voice AI room built in **Rust** and **LiveKit**.

> **Status:** Early build — public showcase of daily engineering progress, code quality, and working style.
> **License:** Proprietary — **All Rights Reserved**. Publicly viewable for portfolio/review only. Not open source. See [LICENSE](./LICENSE).

## What This Repo Shows

AURA is a low-latency voice room where humans can speak naturally and an AI assistant joins to listen and respond when addressed.

This repository focuses on:
- Clean, async Rust workspace structure (`apps/agent`, `crates/providers`)
- Explicit error modeling (`thiserror` in libraries, `anyhow` in binaries)
- Structured logging with secret redaction
- Cancellation-safe async tasks and timeouts (`tokio`, `tokio-util`)
- Small, verifiable daily increments with unit tests, `rustfmt`, and `clippy -D warnings`

> Internal architecture specifications, contracts, and design documents are maintained privately and shared only with invited contributors.

## Workspace Layout

```text
.
├── .cargo/config.toml      # Windows MSVC static CRT alignment for libwebrtc
├── apps/
│   ├── agent/              # LiveKit voice worker (async Rust / Tokio)
│   └── api/                # Axum HTTP API (/api/v1 auth & sessions)
├── crates/
│   ├── core/               # Domain types, argon2 auth, SQLx Postgres layer
│   └── providers/          # Shared provider error & streaming types
├── frontend/               # Next.js App Router UI (TypeScript, Tailwind, LiveKit)
├── Cargo.toml
├── Cargo.lock
└── .env.example            # Required environment variable names (no secrets)
```

## Build Progress

- [x] **Day 1 — Voice worker foundation:** Cargo workspace, redacted env config, scoped LiveKit JWT minting, room connect with timeout/cancellation, single human audio track subscription (16 kHz mono), unit tests, `fmt`, and `clippy`.
- [x] **Day 2 — Streaming STT adapter:** Provider-agnostic STT handle (`crates/providers`), Deepgram Flux WebSocket client (`linear16` 16 kHz mono), `TurnInfo` parser, bounded audio/event queues with non-blocking drop policy, privacy-safe turn logging (`metadata` at `info`, text at `debug`).
- [x] **Day 3 — Streaming LLM + TTS pipeline:** Gemini SSE streaming (`x-goog-api-key`, `thinkingBudget: 0`), incremental `SentenceChunker`, Deepgram Aura-2 WebSocket TTS (24 kHz mono with odd-byte PCM carry buffer), LiveKit audio track publishing, word-boundary `"aura"` detection, early barge-in cancellation hook, per-turn latency milestone logging.
- [x] **Day 4 — Resilience & retry policy:** Contract C5 retry-once on transient provider errors before audio playback, 29/29 unit tests passing (`fmt` + `clippy -D warnings`). Live audio/latency benchmark pending local LiveKit + API keys.
- [x] **Day 5 — Core domain, DB & auth API:** `crates/core` (argon2id via `spawn_blocking`, HS256 session JWT, SQLx pool & embedded migrations), `apps/api` (`POST /auth/register`, `POST /auth/login`, `POST /auth/logout`, `GET /me`, HttpOnly cookies, C1 error envelope), 39/39 workspace tests passing.
- [x] **Day 6 — Rooms, invites, consent & LiveKit tokens:** Transactional room creation, `FOR UPDATE` row-locked 3-human invite join, idempotent consent storage, and server-side room-scoped LiveKit JWT minting (1 h TTL), 42/42 workspace tests passing.
- [x] **Day 7 — Next.js browser UI:** TypeScript strict + Tailwind v4 + LiveKit client SDK — sign-in/register, rooms lobby, consent dialog, live audio room with remote audio attachment, and always-visible connection/mic/AI status bar (`eslint` + `next build` clean).
- [x] **Days 8–10 — Multi-speaker voice & controls (TG3):** Per-track Deepgram Flux STT streams, single room task ordering turns by speech start, bounded 12-turn conversation context, Contract C4 data-channel events (`agent.state`, `transcript.*`, `agent.ask`, `agent.mute`), and **Ask AURA / Mute AURA** controls in the UI (49/49 Rust tests + `eslint` + `next build` passing).
- [x] **Days 11–12 — Live transcript, persistence & summary (TG4):** Session/turn persistence (`turns` with `interrupted` flag), C2 internal agent server (constant-time `x-internal-key`), C1 transcript/summary/agent start-stop endpoints with membership checks, Gemini post-call summary generation with `pending`/`ready`/`failed` retry UI, and live transcript display (74/74 Rust tests + `eslint` + `next build` passing).
- [x] **Days 13–15 — Hardening, deployment & CI (TG5):** Provider fault-injection tests, multi-stage production Dockerfiles (`Dockerfile.api`, `Dockerfile.agent`), `.dockerignore`, and GitHub Actions CI workflow (`.github/workflows/ci.yml`). Live 10-minute 3-person latency test pending live keys & Supabase.

## Deployment

Production containers are provided for both Rust services:

```bash
docker build -f Dockerfile.api -t aura-api .
docker build -f Dockerfile.agent -t aura-agent .
```

The `frontend/` Next.js app deploys cleanly to any Node.js host or Vercel with `NEXT_PUBLIC_API_BASE_URL` pointing to `aura-api`. All secrets are supplied via runtime environment variables (see `.env.example`).

> **Note:** Docker builds and the live 10-minute 3-person voice session require Docker, Supabase Postgres, LiveKit Cloud, Deepgram, and Gemini credentials and are not run in offline unit verification.

## Verification Standards

Before committing any milestone:

```powershell
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

## License

Copyright (c) 2026 Aditya Maharshi. All rights reserved.
See [LICENSE](./LICENSE) for full terms.
