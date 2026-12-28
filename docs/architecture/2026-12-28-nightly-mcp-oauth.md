# OAuth MCP com Microsoft Entra ID (ChatGPT)

## Fluxo e limites

O Nightly atua como servidor de autorização OAuth e como servidor de recursos MCP. O Entra ID autentica a conta institucional; o Nightly valida a identidade com o OIDC já existente (tenant, domínio, assinatura, audience, nonce e PKCE). O token Microsoft nunca é entregue ao ChatGPT. O primeiro login pelo OAuth provisiona o mesmo usuário, vínculo e cota padrão do portal, sem exigir sessão web anterior.

1. ChatGPT consulta `https://nightly.nite.tec.br/mcp`, recebe 401 com `resource_metadata` e descobre o servidor OAuth.
2. ChatGPT redireciona o navegador para o Nightly com `client_id`, `redirect_uri`, `state`, `resource`, escopos e PKCE S256. O Nightly encaminha para o Entra ID com state, nonce e PKCE próprios.
3. A conta institucional entra na Microsoft e autoriza explicitamente o compartilhamento dos dados de leitura com o ChatGPT. O Nightly retorna um código descartável de 2 minutos ao callback exato do ChatGPT.
4. ChatGPT troca código e verifier por access token (15 minutos) e, com `offline_access`, refresh token rotativo (validade máxima da conexão de 30 dias). Apenas hashes de credenciais são persistidos. Reutilização de refresh anterior revoga a conexão. Desativar a conta invalida todas as credenciais MCP.
5. ChatGPT chama as mesmas sete ferramentas de leitura do MCP. Não há acesso administrativo global, mesmo para administrador, nem ferramentas de mutação. REST, chat nativo e tokens MCP manuais continuam independentes. O usuário pode revogar cada conexão em IA Operacional.

A fase atual suporta um cliente confidencial pré-registrado (ChatGPT), com segredo distinto do Entra. Um administrador configura o app MCP no workspace do ChatGPT, e os usuários autorizam individualmente. A disponibilidade de apps personalizados depende do plano e políticas do workspace. Para distribuição autônoma a clientes de IA/workspaces independentes, será necessário implementar registro de clientes (CIMD/DCR) ou cadastros individuais; não distribua o segredo do cliente aos alunos.

## Homologação

### 1. Microsoft Entra ID

No App Registration já usado pelo Nightly, em Authentication > Web, adicione exatamente:

`https://nightly.nite.tec.br/api/v1/mcp/oauth/entra/callback`

Preserve a URI existente `https://nightly.nite.tec.br/api/v1/auth/oidc/callback`. Não habilite implicit grant nem altere o tenant. O Nightly reutiliza `ENTRA_TENANT_ID`, `ENTRA_CLIENT_ID`, `ENTRA_CLIENT_SECRET` e o fluxo OIDC existentes. A Microsoft precisa permitir os usuários institucionais previstos pelo projeto; políticas de consentimento e Conditional Access continuam aplicáveis.

### 2. VM Nightly

Após publicar a revisão e validar os testes em banco de homologação, faça backup PostgreSQL com `pg_dump` compatível com a versão do servidor (18). Na VM, atualize a revisão e compile:

```bash
cd ~/src/Nightly
cargo test --locked -p nightly-api -p nightly-ai -p nightly-domain -p nightly-policy
cargo build --release --locked -p nightly-api -p nightly-worker
cd apps/web
npm run build
cd ../..
```

Confirme que não há tarefas queued/running, interrompa os três serviços, aplique a migração com `./target/release/nightly-api --migrate-only` usando a configuração real da aplicação, confirme o resultado no PostgreSQL e reinicie os serviços. Não altere a migração 0011.

```sql
SELECT version, description, success FROM _sqlx_migrations WHERE version=12;
\d mcp_oauth_flows
\d mcp_oauth_grants
\d mcp_oauth_spent_refresh
```

No arquivo de ambiente real da API, configure:

```dotenv
FRONTEND_ORIGIN=https://nightly.nite.tec.br
NIGHTLY_MCP_ENABLED=true
NIGHTLY_MCP_OAUTH_ENABLED=true
NIGHTLY_MCP_OAUTH_CLIENT_ID=nightly-chatgpt
NIGHTLY_MCP_OAUTH_CLIENT_SECRET=SUBSTITUIR_POR_SEGREDO_ALEATORIO
NIGHTLY_MCP_OAUTH_REDIRECT_URI=https://chatgpt.com/connector_platform_oauth_redirect
```

Gere o segredo do cliente com `openssl rand -hex 32` em ambiente seguro. Não grave o segredo no Git, logs ou chat. Use a URI de callback exata mostrada pelo ChatGPT, inclusive se for a alternativa específica `https://chatgpt.com/connector/oauth/...`. Não use o segredo de cliente Microsoft no ChatGPT. Habilite a flag somente após o App Registration e o proxy estarem prontos. A API rejeita configurações OAuth incompletas. Em caso de problema, desabilite apenas `NIGHTLY_MCP_OAUTH_ENABLED` e reinicie a API; o MCP manual permanece funcional, e a migração é aditiva.

### 3. Nginx e Cloudflare

O proxy existente para o Next.js (`10.77.1.110:3000`, conforme configuração informada) pode continuar sendo utilizado. O Next.js encaminha `/mcp`, `/api/v1/*` e os três endpoints de descoberta para `127.0.0.1:3001`. Não é necessário um novo registro DNS, outro certificado, nem expor a porta da API.

Confira com `sudo nginx -T` se os caminhos `/.well-known/` são bloqueados por regras para arquivos ocultos. Se for necessário, inclua no bloco HTTPS existente (preserve quaisquer regras já necessárias de proxy/certificado):

```nginx
location ^~ /.well-known/oauth- {
    proxy_pass http://10.77.1.110:3000;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_cache off;
}
location ^~ /api/v1/mcp/oauth/ {
    proxy_pass http://10.77.1.110:3000;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-Proto $scheme;
    proxy_set_header Authorization $http_authorization;
    proxy_cache off;
    access_log off;
}
```

Mantenha proteção de rate limit no MCP e aplique limites razoáveis também aos endpoints OAuth. Evite gravar parâmetros de query OAuth nos logs (state, code), inclusive em Cloudflare; o exemplo desabilita o log de acesso apenas para o prefixo OAuth. Não registre Authorization, cookies ou corpo de token; não habilite cache, challenge interativo ou bloqueio do ChatGPT nesses caminhos. Valide `sudo nginx -t && sudo systemctl reload nginx`.

### 4. Testes públicos e ChatGPT

```bash
curl -i -X POST https://nightly.nite.tec.br/mcp \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/json, text/event-stream' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'
curl -fsS https://nightly.nite.tec.br/.well-known/oauth-protected-resource/mcp
curl -fsS https://nightly.nite.tec.br/.well-known/oauth-authorization-server
```

O primeiro deve retornar 401 e `WWW-Authenticate` com `resource_metadata`; os outros 200 JSON com o issuer HTTPS e a audience `/mcp`. No ChatGPT, administrador do workspace habilita Developer mode, cria um app MCP remoto com URL `https://nightly.nite.tec.br/mcp`, autenticação OAuth e credenciais pré-registradas (client ID/segredo do Nightly), conforme a UI e o plano disponíveis. Confirme o callback exibido. Publique/disponibilize o app para os alunos autorizados, não compartilhe os segredos. Conecte o app com a Microsoft e aprove a tela de consentimento Nightly.

Casos de aceite: aluno que nunca acessou o portal entra pela Microsoft e vê somente seus projetos e cota individual; outra conta não vê recursos privados da primeira; admin via MCP também tem somente acesso permitido ao usuário; o token manual anterior funciona; refresh renova o acesso e rejeita refresh já utilizado; revogação em IA Operacional e desativação de usuário interrompem o acesso; conta não institucional é rejeitada; tentativa sem PKCE/redirect diferente/escopo de escrita não emite token; os sete tools continuam sem mutações. Teste novamente login web e fluxo de aprovações do MVP. Não executar testes de integração no banco online: usar `TEST_DATABASE_URL` apontando para um banco descartável com a migração.

Referência: https://developers.openai.com/apps-sdk/build/auth e https://modelcontextprotocol.io/specification/latest/basic/authorization.
