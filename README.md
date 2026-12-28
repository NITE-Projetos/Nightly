# Nightly (`nightly.nite.tec.br`)

Plataforma PaaS interna do **NITE** sobre Proxmox VE, com cotas transacionais, fila persistente (`apalis-postgres`), autenticação Microsoft Entra ID (OIDC + PKCE), auditoria append-only e assistente de IA híbrido sob políticas determinísticas.

> **Segurança (Entrega 1):** A integração Proxmox desta entrega é **100% somente-leitura (`GET`)**. Nenhuma VM, container LXC, rede ou storage é criado ou alterado no cluster (`10.77.0.1`, `10.77.0.2`, `10.77.0.3`).

## Estrutura do Monorepo

- `apps/web` — Next.js (App Router, TypeScript, Tailwind CSS) com tokens visuais de `https://nite.tec.br` e tipos gerados via `openapi-typescript`.
- `services/api` — API REST/JSON + SSE (`Axum`, `127.0.0.1:3001`) com exportação OpenAPI (`--export-openapi`).
- `services/worker` — Worker persistente (`apalis-postgres`) para sincronização do inventário e validação de reservas.
- `crates/domain` — Entidades e erros de domínio puros.
- `crates/policy` — RBAC (5 papéis), herança/avaliação de cotas e classificação de risco.
- `crates/observability` — `tracing`, Prometheus `/metrics` e mascaramento automático de segredos.
- `crates/api-contract` — DTOs compartilhados anotados com `utoipa`.
- `crates/infrastructure` — Repositórios PostgreSQL (`sqlx`) e cliente Proxmox somente-leitura com failover (`10.77.0.1` → `10.77.0.2`).
- `crates/queue` — Adaptador `apalis-postgres` atrás do trait `TaskQueue`.
- `crates/ai` — Adaptadores `Gemini`, `OpenAI`, `Anthropic` e `Ollama`, catálogo fechado de tools read-only validado por JSON Schema.
- `crates/application` — Configuração e estado compartilhado.
- `migrations/` — Migrações PostgreSQL versionadas.
- `docs/` — Especificação da Entrega 1 e ADRs (`0001`, `0002`).

## Executando em `localhost`

1. Copie `.env.example` para `.env` (já criado localmente, ignorado pelo Git) e preencha apenas os segredos desejados — **nunca commite `.env`**.
2. Execute o script de desenvolvimento:

```powershell
pwsh -NoProfile -ExecutionPolicy Bypass -File scripts/dev.ps1
```

Por padrão (`Abordagem A`), `scripts/dev-db.ps1` inicializa um PostgreSQL 18 user-space em `.dev/pgdata` (porta `5433`), sem exigir privilégios de administrador. Para usar o serviço global `postgresql-x64-18` na porta `5432`, basta ajustar `DATABASE_URL` no `.env`.

### Endpoints locais

- Frontend: `http://localhost:3000`
- API: `http://127.0.0.1:3001/api/v1/health`
- OpenAPI JSON: `http://127.0.0.1:3001/api/v1/openapi.json`
- Métricas Prometheus: `http://127.0.0.1:3001/metrics`

## Configurando Token Proxmox Somente-Leitura (`PVEAuditor`)

No Proxmox (`https://10.77.0.1:8006` → **Datacenter → Permissions**):
1. Crie o usuário `nightly-ro@pve`.
2. Crie o API Token `nightly-ro@pve!inventory` com **Privilege Separation** habilitado.
3. Adicione permissão `PVEAuditor` em `/` tanto para `nightly-ro@pve` quanto para `nightly-ro@pve!inventory` (`Propagate` marcado).
4. Preencha `PROXMOX_API_TOKEN_ID` e `PROXMOX_API_TOKEN_SECRET` no `.env`.

## Configurando Microsoft Entra ID (OIDC)

No Microsoft Entra ID App Registration, adicione as Redirect URIs:
- `http://localhost:3001/api/v1/auth/oidc/callback`
- `https://nightly.nite.tec.br/api/v1/auth/oidc/callback`

Preencha `ENTRA_TENANT_ID`, `ENTRA_CLIENT_ID`, `ENTRA_CLIENT_SECRET` e `BOOTSTRAP_ADMIN_EMAIL` no `.env`.

Enquanto `APP_ENV=development` em loopback (`127.0.0.1`), `NIGHTLY_DEV_AUTH_BYPASS=true` libera o login rápido auditado na tela `/login`. Em produção, esse endpoint permanece bloqueado por código.

## MCP externo (somente leitura)

A primeira etapa de MCP utiliza os servicos operacionais compartilhados e um token individual revogavel. E desabilitada por padrao; consulte [a arquitetura e o roteiro de homologacao com Nginx](docs/architecture/2026-12-28-nightly-mcp-readonly.md).

### OAuth do ChatGPT (pós-MVP)

O MCP também pode ser habilitado com OAuth e Microsoft Entra ID, sem token manual nem login prévio no portal. Consulte [o fluxo OAuth e roteiro de homologação](docs/architecture/2026-12-28-nightly-mcp-oauth.md).
