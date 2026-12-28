# Nightly MCP - primeira etapa (somente leitura)

## Estado e limites

A camada `crates/operations` fornece consultas autenticadas reutilizadas por REST, IA nativa e MCP. Provisionamento, OpenTofu, aprovacoes e fila continuam no fluxo anterior. A listagem REST continua reconciliando o inventario; a consulta MCP nao executa reconciliacao nem qualquer operacao de infraestrutura.

O endpoint `/mcp` usa JSON-RPC 2.0, Streamable HTTP stateless, respostas JSON, sem SSE de servidor. Suporta a negociacao das revisoes 2025-03-26, 2025-06-18 e 2025-11-25; nao declara suporte a revisoes posteriores. O SDK rmcp nao estava disponivel localmente e o acesso ao registry estava bloqueado. O adaptador foi isolado em `services/api/src/mcp.rs` para futura substituicao por SDK quando possivel.

**MCP desabilitado por padrao** (`NIGHTLY_MCP_ENABLED=false`). Nao e necessario ter chave de nenhum provedor de IA. A autorizacao OAuth/Entra especifica para clientes MCP sera uma etapa posterior; por enquanto o cliente precisa aceitar um Bearer token manual. O token e exclusivo do MCP, nao funciona como sessao REST, dura sete dias, tem digest armazenado, e pode ser substituido ou revogado pelo usuario autenticado. Cada conta tem um token ativo; a desativacao da conta o revoga. Mesmo um admin recebe escopo de usuario: projetos proprios/compartilhados e cota individual. A visao global do datacenter nao e exposta nesta fase.

## Ferramentas

- list_projects
- list_project_resources (project_id opcional)
- list_live_resources (telemetria, status da origem e timestamp)
- get_quota_summary
- list_tasks
- get_task_status (task_id)
- list_approvals

As respostas sao projeções limitadas, sem planos, parametros de tarefas, credenciais, IPs internos, endpoints de gerenciamento ou chaves de state. Listas grandes sao limitadas a 100 itens, sinalizando truncamento; tarefas usam a janela existente de 50. Todas as consultas aceitas de ferramentas passam pela autorizacao e registram auditoria. Nao existe ferramenta de escrita, aprovacao ou execucao de shell.

## Homologacao e publicacao com Nginx

1. Antes de atualizar producao, fazer backup do banco e executar testes em banco separado. A migracao 0011 cria exclusivamente a tabela mcp_read_tokens.
2. Atualizar API, worker e web em conjunto seguindo o processo de deploy atual. Manter o MCP desabilitado ate configurar e testar a borda.
3. O Next.js encaminha /mcp ao backend interno, assim como as rotas /api/v1. Alternativamente, Nginx pode encaminhar /mcp diretamente para o upstream privado da API. Exemplo **ilustrativo**, adaptar ao upstream ja configurado e nao substituir o virtual host existente:

    ```nginx
    # Dentro do bloco http, uma vez:
    limit_req_zone $binary_remote_addr zone=nightly_mcp:10m rate=5r/s;

    # Dentro do server HTTPS de nightly.nite.tec.br:
    location = /mcp {
        limit_req zone=nightly_mcp burst=10 nodelay;
        limit_req_status 429;
        client_max_body_size 16k;
        proxy_pass http://UPSTREAM_PRIVADO_DA_API;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-Proto $scheme;
        proxy_set_header Authorization $http_authorization;
        proxy_set_header Origin $http_origin;
        proxy_cache off;
        proxy_buffering off;
        proxy_read_timeout 65s;
    }
    ```

    Se o upstream for o Next.js, preservar o encaminhamento de headers no proxy existente. O status e os controles do token passam via /api/v1/mcp/token. Validar com nginx -t antes de recarregar. Nao incluir Authorization nos logs, nao expor portas da API, PostgreSQL, Proxmox ou /metrics. Usar HTTPS e confirmar a origem FRONTEND_ORIGIN=https://nightly.nite.tec.br.
4. Habilitar NIGHTLY_MCP_ENABLED=true na API, reiniciar API e acessar IA Operacional. Gerar o token, copiar URL e credencial apenas para um cliente confiavel que permita Authorization: Bearer.
5. Validar o protocolo: initialize com protocolVersion 2025-11-25; notifications/initialized; tools/list; tools/call com name list_projects e arguments {}. O cliente deve enviar Content-Type: application/json, Accept: application/json, text/event-stream e Authorization. Em chamadas subsequentes enviar MCP-Protocol-Version com a versao negociada. GET /mcp retorna 405 autenticado.
6. Testar com duas contas: isolamento dos projetos, cotas individuais, 401 sem token/invalido/revogado/expirado, 403 para Origin de terceiros, erro para ferramenta desconhecida, e impossibilidade de chamar REST com a credencial MCP. Desativar usuario e confirmar invalidacao. Confirmar que o chat e o fluxo existente de aprovacoes continuam funcionando.

## Proximas etapas

OAuth compativel com clientes remotos, escopos por conexao/projeto, credenciais multiplas, paginacao, gestao de clientes e visao administrativa explicitamente autorizada. Posteriormente ferramentas de proposta (nunca apply direto), GitHub App e publicacao de aplicacoes pelo Nginx. Nenhuma configuracao de producao e alterada por esta entrega.
