# ADR 0002: Microsoft Entra ID OIDC and Session Strategy

- **Status:** Accepted
- **Date:** 2026-12-23

## Context

Nightly starts with internal NITE operators and prepares for multi-tenant expansion. The project requires OIDC/OAuth2 authentication without storing session tokens in `localStorage`.

## Decision

1. Use **Microsoft Entra ID** via OIDC Authorization Code + PKCE (`S256`) with `state` and `nonce` persisted in PostgreSQL (`oidc_auth_states`) and short expiration.
2. Validate returned ID token claims (`iss`, `aud`, `exp`, `nonce`) against the configured Entra tenant and client ID; verify signatures using the tenant JWKS endpoint.
3. Persist opaque server-side sessions in PostgreSQL storing only the SHA-256 hash of the session token (`sessions.token_hash`). Deliver the token in an `HttpOnly`, `SameSite=Lax` cookie (`Secure` enabled whenever `APP_ENV != development`). Include a per-session CSRF token (`X-CSRF-Token`) validated on state-changing requests.
4. Automatically assign authenticated users to the initial `NITE` tenant: `platform_admin` if their email matches `BOOTSTRAP_ADMIN_EMAIL`, otherwise `viewer` until elevated by an administrator.
5. Support a strictly guarded localhost-only development bypass (`POST /api/v1/auth/dev-login`) enabled **only** when `APP_ENV=development`, `NIGHTLY_DEV_AUTH_BYPASS=true`, and the server bind address is loopback (`127.0.0.1`, `::1`, or `localhost`). Every bypass login is recorded in `audit_events`.

## Consequences

- No credentials or JWTs are exposed to frontend JavaScript or `localStorage`.
- Sessions can be revoked immediately in PostgreSQL.
- Local development proceeds smoothly prior to registering the Entra ID App Registration redirect URI (`http://localhost:3001/api/v1/auth/oidc/callback` and later `https://nightly.nite.tec.br/api/v1/auth/oidc/callback`).
