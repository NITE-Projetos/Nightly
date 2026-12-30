# MCP público (sem autenticação)

## Contrato e limites

O endpoint `/mcp/public` é opcional, independente do catálogo privado
`/mcp`. Não utiliza uma conta de serviço, não cria sessões, não consulta
projetos no PostgreSQL e não pode executar propostas.

| Ferramenta | Resposta |
| --- | --- |
| get_public_platform_info | Descrição do Nightly e modalidades de acesso |
| get_public_datacenter_status | Disponibilidade da conexão de monitoramento, não a saúde completa do datacenter |
| list_public_services | Caminhos públicos documentados do Nightly |

`get_public_datacenter_status` usa a integração somente leitura do Proxmox.
A projeção pública contém somente `monitoring` (available/unavailable),
`scope`, `checked_at` e `cache_ttl_seconds`. O cache de 60 segundos e
timeout de 8 segundos evitam polling concorrente por clientes anônimos.
Não são retornados hosts, VMIDs, nomes de máquinas, IPs, endpoints de
gerenciamento, versões do Proxmox, storages, rede, métricas ou mensagens internas.

Todas as 15 ferramentas privadas permanecem indisponíveis neste endpoint,
mesmo que o cliente envie um token. Não há fallback para permissões de usuário
ou administrador. O endpoint privado não aceita consultas anônimas.

## Habilitação e teste

Não há migração de banco. Compile a API, reconstrua o frontend (a regra de
rewrite Next.js é nova) e reinicie os serviços conforme o deployment existente.
No ambiente da API, configure:

```env
NIGHTLY_MCP_ENABLED=true
NIGHTLY_MCP_PUBLIC_ENABLED=true
```

A flag pública vem desabilitada por padrão. A flag de propostas e o OAuth
privado não precisam ser modificados.

```bash
curl -sS -X POST https://nightly.nite.tec.br/mcp/public \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/json, text/event-stream' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'

curl -sS -X POST https://nightly.nite.tec.br/mcp/public \
  -H 'Content-Type: application/json' \
  -H 'Accept: application/json, text/event-stream' \
  -d '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_public_datacenter_status","arguments":{}}}'

curl -sS -X POST https://nightly.nite.tec.br/mcp/public \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"list_projects","arguments":{}}}'
```

Esperado: três ferramentas, projeção pública de status e erro JSON-RPC
`Unknown tool`, respectivamente. O POST equivalente em `/mcp` sem token
deve retornar HTTP 401. GET/DELETE no endpoint público retornam 405 quando
habilitado e 404 quando desabilitado. Nenhum token é exigido.

No Claude, adicione o conector remoto com URL
`https://nightly.nite.tec.br/mcp/public` e método de login "Sem login".
O suporte a conectores depende do cliente/plano e das políticas do workspace.

## Proteção do endpoint

Qualquer pessoa na internet poderá usar a URL, não somente o colega.
Use rate limit no Nginx/Cloudflare antes de habilitar acesso público duradouro.
Exemplo: declarar `limit_req_zone $binary_remote_addr zone=nightly_mcp_public:10m rate=2r/s;`
no contexto `http` do Nginx; adicionar um `location = /mcp/public` no
server block Nightly, reutilizando o upstream/proxy-params existente, com
`limit_req zone=nightly_mcp_public burst=10 nodelay;` e
`limit_req_status 429;`. Não registrar tokens, cabeçalhos de autorização ou
corpos de requisição. Com Cloudflare, revisar os IPs de origem confiáveis antes
de usar cabeçalhos de IP real.

Desabilitar a flag pública e reiniciar a API encerra o acesso anônimo.
O log da API registra apenas o nome da ferramenta pública, sem atribuir
uma identidade a quem não se autenticou.
