# Security Policy

## Supported Versions

AURA is currently in active pre-1.0 development on the `main` branch. Security fixes are applied to `main`.

| Version / Branch | Supported |
| --- | --- |
| `main` | Yes |

## Reporting a Vulnerability

Do not open public GitHub issues for suspected security vulnerabilities.

Please report vulnerabilities privately using **GitHub Security Advisories**:
1. Navigate to the repository **Security** tab on GitHub.
2. Select **Advisories** and click **Report a vulnerability**.
3. Include a clear description of the issue, reproduction steps, affected component (`apps/api`, `apps/agent`, `crates/core`, `crates/providers`, or `frontend`), and potential impact.

## Implemented Security Controls

- **Password hashing:** Argon2id via `tokio::task::spawn_blocking` (`crates/core/src/auth.rs`).
- **Session authentication:** HS256 JWT stored in `HttpOnly; SameSite=Lax` cookies with configurable `COOKIE_SECURE` flag and minimum 16-character `SESSION_SECRET` validation (`apps/api/src/config.rs`, `apps/api/src/routes/auth.rs`).
- **Internal control plane (C2):** Constant-time comparison of `x-internal-key` using `subtle::ConstantTimeEq`, failing closed (`503` when unconfigured, `401` when invalid) (`apps/agent/src/server.rs`).
- **Secret redaction:** Custom `fmt::Debug` implementations on `ApiConfig` and `agent::Config` redact all credentials and database URLs from structured logs.
- **CORS & access control:** Explicit `CORS_ORIGIN` allowlist with credentials; room membership checks and `FOR UPDATE` row-locked 3-human capacity enforcement on invite joins (`crates/core/src/db.rs`).
- **Container hardening:** Multi-stage Dockerfiles (`Dockerfile.api`, `Dockerfile.agent`) run as a non-root `aura` user.
