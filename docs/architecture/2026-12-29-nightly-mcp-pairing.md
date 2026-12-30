# Nightly MCP — emparelhamento por sessão web

## Fluxo

O conector local inicia uma requisição de emparelhamento com escopo explícito
(`read` por padrão; `propose` se habilitado). A API gera dois segredos aleatórios
independentes (256 bits): o código de verificação do navegador e o segredo de
dispositivo do cliente. Somente os hashes são persistidos. O prazo é 5 minutos.

1. O conector abre a URL HTTPS oficial no navegador padrão. O usuário confere
   o código exibido pelos dois lados, a conta e o escopo.
2. A página reutiliza a sessão HttpOnly do Nightly. Se ausente, solicita login
   Microsoft no portal e retorno à página de autorização. A IA nunca recebe o cookie.
3. A confirmação humana é um POST autenticado, com CSRF e Origin exigidos,
   no domínio Nightly. Não se confirma por GET ou por redirecionamento.
4. O cliente consulta a API com seu segredo de dispositivo, separado do código
   do navegador. Antes de aprovação, recebe apenas `authorization_pending`;
   após aprovação e verificação da sessão, troca o segredo uma única vez por
   uma credencial bearer `nite_pair_` de sete dias.
5. O conector usa a credencial apenas para HTTPS `/mcp` (sem redirects), e
   oferece stdio ao cliente IA local. O token não aparece no Markdown, na
   configuração MCP ou na saída do conector.

Não é uma implementação interoperável do OAuth Device Authorization Grant:
é um fluxo próprio para o conector local Nightly. O OAuth existente e os
tokens manuais continuam funcionando. O endpoint público continua separado.

## Controles e riscos

- `mcp_pair_requests` tem limite de 200 requisições pendentes, limpeza de
  expiradas e intervalo mínimo de polling de 2 segundos. Cada usuário/tenant
  pode manter até 10 conexões pareadas ativas. Use rate limit externo: o início
  anônimo pode ser abusado para preencher o limite.
- A solicitação de início e polling não exige sessão porque faz parte da
  vinculação, mas não entrega informações privadas sem consentimento prévio e
  segredo de dispositivo válido. A aprovação exige sessão, Origin e CSRF.
- A emissão e o consumo do segredo são transacionais. O token armazenado
  no servidor é um hash. O grant é independente da sessão e da credencial
  manual. O logout anterior à troca cancela o pairing; após a emissão, o
  logout não revoga o grant. A desativação da conta apaga os grants.
- O servidor verifica usuário ativo, tenant, membership e validade em
  toda chamada; o MCP atribui Role::User mesmo ao administrador e usa as
  permissões existentes. Escopo propose ainda depende da flag e da aprovação
  humana no portal. Nenhum inventário administrativo global é exposto.
- O consentimento mostra a identidade e as permissões. O código curto
  é uma conferência visual, não a credencial. Um atacante ainda pode tentar
  induzir um usuário a autorizar um link originado por terceiro. Compare
  o código e não aceite solicitações que não tenham sido iniciadas por você.
- O cliente usa DPAPI no Windows e arquivo privado 0600 no macOS/Linux.
  Outros processos no mesmo usuário podem ler/descriptografar credenciais.
  Não usar em computadores não confiáveis; não enviar token para IAs ou logs.
- Não existe renovação silenciosa; reparear em caso de expiração. A revogação
  por conexão não afeta o token manual, OAuth, nem os outros dispositivos.
- A flag de pairing bloqueia a autenticação de todos os tokens pareados;
  grants não expirados podem voltar a funcionar se reabilitada. Revogue
  individualmente quando desejar invalidar permanentemente.

## Implantação

1. Publicar alterações, atualizar VM, executar testes Rust e Python.
2. Backup atualizado do PostgreSQL, verificar tarefas queued/running, parar
   API/worker/web e aplicar migração 0014 com `nightly-api --migrate-only`.
3. Compilar frontend, iniciar serviços e validar o MVP. A flag de pairing é
   desligada por padrão:

```env
NIGHTLY_MCP_ENABLED=true
NIGHTLY_MCP_PAIRING_ENABLED=false
```

4. Configure limites Nginx/Cloudflare antes de habilitar, mantenha HTTPS
   e não registre corpo, cookies ou Authorization. Exemplo no contexto
   `http` do Nginx:

```nginx
limit_req_zone $binary_remote_addr zone=nightly_pair:10m rate=2r/s;
```

No server block Nightly, adicione um location exclusivo que reuse o upstream
e os parâmetros do proxy existentes. Não exponha o backend na internet.

```nginx
location ^~ /api/v1/mcp/pair/ {
    limit_req zone=nightly_pair burst=10 nodelay;
    limit_req_status 429;
    client_max_body_size 16k;
    access_log off;
    proxy_pass http://10.77.1.110:3000;
    include snippets/proxy-params.conf;
}
```

Confirme o IP atual do upstream antes de copiar. Se Cloudflare estiver
proxied, avalie os IPs de origem confiáveis; nunca aceite X-Forwarded-For
arbitrário como identidade. Não cacheie os endpoints. Após validar Nginx
(`nginx -t`), habilite a flag e reinicie somente a API.

5. Na IA Operacional, baixe o [guia](../NIGHTLY-IA.md). URLs de distribuição
   pública: `/api/v1/mcp/pair/guide` e `/api/v1/mcp/pair/client.py`.
   O conteúdo é incorporado à API no build; não contém segredos.
6. Execute o roteiro expresso em dois computadores, com contas distintas.
   Teste antes/após consentimento, escopo leitura, revogação, expiração,
   propostas autorizadas e tentativas de consultar recursos privados alheios.
   Verifique o endpoint privado sem token: deve retornar HTTP 401. O endpoint
   público deve manter exatamente o catálogo público.

### Testes

```bash
cargo test --locked -p nightly-api -p nightly-ai -p nightly-domain -p nightly-policy
python3 -B -m unittest discover -s scripts -p 'test_nightly_mcp.py' -v
# Apenas em PostgreSQL de teste separado; nunca use o banco online.
TEST_DATABASE_URL='postgres://.../nightly_test' cargo test --locked \
  -p nightly-infrastructure --test infra_integration \
  mcp_pairing_requires_browser_approval_is_one_time_and_isolated -- --exact
```
