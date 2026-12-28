![AURA — Real-Time Multi-Speaker Voice AI Room](./docs/assets/banner.svg)

<p align="center">
  <img src="https://img.shields.io/badge/Rust-2021-161B22?style=flat-square&logo=rust&logoColor=58A6FF&labelColor=0D1117" alt="Rust" />
  <img src="https://img.shields.io/badge/LiveKit-WebRTC-161B22?style=flat-square&color=58A6FF&labelColor=0D1117" alt="LiveKit" />
  <img src="https://img.shields.io/badge/Next.js-16-161B22?style=flat-square&logo=nextdotjs&logoColor=E6EDF3&labelColor=0D1117" alt="Next.js" />
  <img src="https://img.shields.io/badge/License-All%20Rights%20Reserved-161B22?style=flat-square&color=BC8CFF&labelColor=0D1117" alt="All Rights Reserved" />
</p>

# AURA

Real-time multi-participant voice AI room built in Rust, LiveKit, and Next.js.

> **License:** Proprietary — **All Rights Reserved**. This repository is publicly visible solely for portfolio, showcase, and code-review purposes. It is not open source. See [LICENSE](./LICENSE).

## Overview

AURA is a low-latency voice room where up to three human participants can speak naturally over WebRTC while an AI voice assistant joins the room, listens via per-speaker streaming speech-to-text, responds when addressed (by name `"aura"` or via the UI control), and produces a persisted transcript and post-call summary.

## Problem Statement

Most voice AI applications are built around single-user turn-taking. Group voice conversations introduce concurrent speakers, overlapping audio tracks, turn-ordering ambiguity, accidental triggers, and mid-sentence interruptions (barge-in). AURA addresses these constraints with a dedicated async Rust voice worker, bounded non-blocking audio queues, explicit per-room turn serialization, and cancellation-safe streaming pipelines.

## Key Features

- **Multi-speaker streaming voice pipeline (`apps/agent`, `crates/providers`):**
  - Per-participant Deepgram Flux WebSocket STT (`linear16`, 16 kHz mono) with bounded audio/event queues.
  - Room-level turn ordering by speech start time with a bounded 12-turn conversation context window.
  - Word-boundary `"aura"` wake-word detection and explicit UI **Ask AURA** / **Mute AURA** controls over LiveKit data channels (`agent.state`, `transcript.*`, `agent.ask`, `agent.mute`).
  - Streaming Gemini SSE LLM responses piped through an incremental `SentenceChunker` into Deepgram Aura-2 WebSocket TTS (24 kHz mono) and published back to LiveKit.
  - Barge-in cancellation and pre-playback retry-once resilience on transient provider errors.
- **Control plane and persistence (`apps/api`, `crates/core`, `migrations`):**
  - User registration and login with Argon2id password hashing (`spawn_blocking`) and HS256 JWT `HttpOnly; SameSite=Lax` session cookies.
  - Transactional room creation, `FOR UPDATE` row-locked 3-human invite joins, idempotent consent storage, and room-scoped LiveKit JWT minting.
  - Internal C2 session lifecycle API (`POST /internal/sessions`, `DELETE /internal/sessions/{session_id}`) secured with constant-time `x-internal-key` verification (`subtle::ConstantTimeEq`).
  - Persisted session turns (including `interrupted` flag) and Gemini-powered post-call summaries (`pending` / `ready` / `failed` with retry).
- **Web client (`frontend`):**
  - Next.js App Router + TypeScript + Tailwind CSS v4 + `livekit-client` UI with auth, rooms lobby, consent dialog, live audio room, live transcript, status bar, and post-call summary view.

## Architecture

```mermaid
flowchart LR
    Browser["Next.js Frontend (LiveKit Client)"]
    API["apps/api (Axum HTTP /api/v1)"]
    Agent["apps/agent (Voice Worker + C2)"]
    PG["PostgreSQL (SQLx)"]
    LK["LiveKit Server (WebRTC)"]
    DG_STT["Deepgram Flux STT (WS)"]
    LLM["Gemini SSE LLM"]
    DG_TTS["Deepgram Aura-2 TTS (WS)"]

    Browser -- "HTTPS + HttpOnly Cookie" --> API
    Browser -- "WebRTC Audio + Data Channel" --> LK
    API -- "SQLx Pool + Migrations" --> PG
    API -- "C2 HTTP (x-internal-key)" --> Agent
    API -- "Post-call Summary" --> LLM
    Agent -- "WebRTC Subscribe/Publish" --> LK
    Agent -- "Turn Persistence" --> PG
    Agent --> DG_STT
    Agent --> LLM
    Agent --> DG_TTS
```

## Tech Stack

- **Backend & Voice Worker:** Rust (2021 edition), Tokio, Axum 0.8, SQLx 0.8 (PostgreSQL), `livekit` / `livekit-api`, `tokio-tungstenite`, `reqwest`, `argon2`, `jsonwebtoken`, `subtle`, `thiserror`, `anyhow`, `tracing`
- **Frontend:** Next.js 16, React 19, TypeScript 5.9, Tailwind CSS v4, `livekit-client`
- **External Services:** PostgreSQL 17 (or Supabase), LiveKit, Deepgram (Flux STT + Aura-2 TTS), Google Gemini API

## Project Structure

```text
.
├── .cargo/config.toml          # Windows MSVC static CRT alignment for libwebrtc
├── .github/
│   ├── workflows/ci.yml        # Rust fmt/clippy/test + Frontend lint/build
│   ├── dependabot.yml          # Weekly dependency updates
│   ├── PULL_REQUEST_TEMPLATE.md
│   └── ISSUE_TEMPLATE/
├── apps/
│   ├── agent/                  # LiveKit voice worker and internal C2 server
│   └── api/                    # Axum HTTP API (/api/v1)
├── crates/
│   ├── core/                   # Domain models, Argon2id auth, JWT, SQLx DB layer
│   └── providers/              # Provider traits & Deepgram/Gemini adapters
├── frontend/                   # Next.js App Router web application
├── migrations/
│   └── 0001_init.sql           # PostgreSQL schema (embedded via sqlx::migrate!)
├── Dockerfile.agent            # Multi-stage non-root image for aura-agent
├── Dockerfile.api              # Multi-stage non-root image for aura-api
├── .env.example                # Environment variable reference (no secrets)
├── CHANGELOG.md
├── CONTRIBUTING.md
├── LICENSE
└── SECURITY.md
```

## Prerequisites

- **Rust** (stable toolchain with `rustfmt` and `clippy`)
- **Node.js** 22+ and `npm`
- **PostgreSQL** 16+ (or Supabase Postgres)
- **LiveKit** server (local `--dev` or LiveKit Cloud)
- **Linux build dependencies** (for `livekit` WebRTC bindings): `build-essential`, `clang`, `libclang-dev`, `pkg-config`, `libssl-dev`, `libx11-dev`, `libglib2.0-dev`, `libasound2-dev`, `libjpeg-turbo8-dev`
- **API keys** for Deepgram and Gemini (for live voice sessions and summaries)

## Local Setup and Configuration

1. Clone the repository and copy the environment template:

```bash
cp .env.example .env
```

2. Populate `.env` with your local or cloud values:
   - `DATABASE_URL`: PostgreSQL connection string (migrations run automatically on `aura-api` startup).
   - `SESSION_SECRET`: Random secret string of at least 16 characters.
   - `LIVEKIT_URL`, `LIVEKIT_API_KEY`, `LIVEKIT_API_SECRET`: LiveKit server credentials.
   - `INTERNAL_API_KEY`: Shared secret between `apps/api` and `apps/agent`.
   - `DEEPGRAM_API_KEY`, `LLM_API_KEY`, `LLM_MODEL`: Voice and LLM provider configuration.
   - `NEXT_PUBLIC_API_BASE_URL`: Base URL of `aura-api` (default `http://localhost:8080/api/v1`).

## Running the Application

Start each service in a separate terminal:

```bash
# 1. API server (binds API_ADDR, default 127.0.0.1:8080, applies SQLx migrations)
cargo run -p aura-api

# 2. Voice worker (binds AGENT_ADDR, default 127.0.0.1:8081)
cargo run -p aura-agent

# 3. Next.js frontend (http://localhost:3000)
cd frontend
npm ci
npm run dev
```

## API Overview

### Public HTTP API (`apps/api`, prefix `/api/v1`)

| Method | Path | Purpose |
| --- | --- | --- |
| `GET` | `/health` | Health check |
| `POST` | `/auth/register` | Register account and issue session cookie |
| `POST` | `/auth/login` | Authenticate and issue session cookie |
| `POST` | `/auth/logout` | Clear session cookie |
| `GET` | `/me` | Return authenticated user profile |
| `POST` / `GET` | `/rooms` | Create room / list member rooms |
| `POST` | `/rooms/join` | Join room by invite code (row-locked, max 3 humans) |
| `POST` | `/rooms/{id}/token` | Store consent and mint room-scoped LiveKit JWT |
| `POST` | `/rooms/{id}/agent/start` | Start AURA session for room via C2 |
| `POST` | `/rooms/{id}/agent/stop` | Stop active AURA session and trigger summary |
| `GET` | `/rooms/{id}/sessions` | List room sessions and summary status |
| `GET` | `/sessions/{id}/transcript` | Fetch persisted turns for a session |
| `GET` | `/sessions/{id}/summary` | Fetch post-call summary |
| `POST` | `/sessions/{id}/summary/retry` | Retry failed summary generation |

### Internal C2 API (`apps/agent`, header `x-internal-key`)

| Method | Path | Purpose |
| --- | --- | --- |
| `POST` | `/internal/sessions` | Spawn voice worker session for `room_id` / `session_id` |
| `DELETE` | `/internal/sessions/{session_id}` | Cancel and drain active voice worker session |

## Testing and Verification

Run all workspace checks locally before committing:

```bash
# Rust formatting, lints, and unit/fault-injection tests
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Frontend lint and production build
cd frontend
npm ci
npm run lint
npm run build
```

## Docker Deployment

Multi-stage non-root production images are provided for both Rust services:

```bash
docker build -f Dockerfile.api -t aura-api .
docker build -f Dockerfile.agent -t aura-agent .
```

The `frontend/` Next.js app deploys to any Node.js host or Vercel with `NEXT_PUBLIC_API_BASE_URL` pointing to `aura-api`. All secrets are supplied at runtime via environment variables.

## Known Limitations

- Frontend currently has `eslint` and production `next build` verification, but no automated unit or end-to-end browser test suite.
- Database queries in `crates/core/src/db.rs` are verified via unit tests and compile-time embedded migrations, without a live PostgreSQL integration test job in CI.
- Live 10-minute 3-participant voice latency benchmarking requires external LiveKit, Deepgram, Gemini, and Postgres credentials and is not run in offline unit tests.

## Roadmap

- Execute and document live 3-participant latency benchmarks (p50/p95 end-to-end response and barge-in stop latency).
- Add PostgreSQL-backed integration tests for room capacity locking, consent, and turn persistence.
- Add automated frontend component and flow tests.

## Contributing and Security

This repository is a proprietary portfolio showcase (All Rights Reserved). See [CONTRIBUTING.md](./CONTRIBUTING.md) and [SECURITY.md](./SECURITY.md) for guidelines.

## License

Copyright (c) 2026 Aditya Maharshi. All rights reserved. See [LICENSE](./LICENSE) for full terms.
