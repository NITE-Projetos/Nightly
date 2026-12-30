# Nightly MCP — administração do datacenter

## Autorização e compatibilidade

A migração 0015 amplia os escopos do pareamento sem elevar grants existentes.
`read` / `propose`: 7 / 15 ferramentas, projetos próprios ou compartilhados
e cota individual, inclusive para um administrador que escolheu esses escopos.
`cluster_read` / `cluster_propose`: 7 / 18 ferramentas, respectivamente, com
inventário global do Proxmox e cota do tenant NITE. Somente a função admin ativa
do tenant NITE pode aprovar, receber e utilizar esses grants. Promoção não
eleva tokens anteriores e rebaixamento revoga os grants administrativos.
O MCP público permanece independente. Tokens manuais e OAuth antigos mantêm
escopo de projeto e compatibilidade no backend, mas não aparecem na página IA.
O OAuth Microsoft de login do portal permanece intacto.

## Guests externos

O inventário administrativo retorna todos os guests visíveis ao token de
leitura Proxmox, inclusive desligados. `managed_by_nightly` é uma indicação
conservadora baseada em VMIDs reservados/alocados ou recursos não encerrados
no banco, não uma adoção automática. A paginação é por offset (100 por página).

Três propostas novas (ligar, shutdown gracioso, reiniciar) aceitam nó, VMID
e tipo vm/lxc. A API consulta o inventário atualizado e a configuração, exige
nome correspondente e digest, rejeita template, lock, marca de gerenciamento
Nightly e VMID vinculado/reservado. Apenas a identidade mínima e digest são
persistidos; nunca o config completo. Proposta e auditoria são duráveis na
mesma transação. Nenhum projeto, cota ou estado OpenTofu é criado.

O portal exibe as propostas externas em Recursos. O worker exige aprovação
humana, tarefa vinculada, administradores ativos (solicitante/decisor), prazo
de 15 min antes de iniciar, lock por VMID e rechecagem do config usando o
cliente de provisionamento antes de chamar o endpoint de energia. Não importa
nem exclui guests, nem altera CPU, memória, disco ou estado OpenTofu. Não há
reenvio automático após resposta incerta: um UPID salvo pode ser monitorado
na recuperação, sem repetir a operação. Um erro exige inspeção do Proxmox.

Risco residual: o digest indica a configuração, não uma identidade imutável;
uma mudança realizada diretamente no Proxmox entre a verificação e o POST
pode ocorrer. Não realize alterações concorrentes no guest durante o fluxo.
Não aprove operações de energia dos serviços críticos (PostgreSQL, Nginx,
Nightly, etc.) sem análise de impacto e janela apropriada. O token Proxmox de
provisionamento precisa de permissão de energia no alvo externo; não conceder
permissões globais adicionais sem revisar os ACLs.

## Homologação

1. Backup PostgreSQL com pg_dump da mesma versão do servidor, drenar tarefas,
   atualizar código, compilar API/worker, parar serviços e aplicar migration
   0015 com `nightly-api --migrate-only`. Verificar `_sqlx_migrations`.
2. Recompilar web e iniciar os três serviços. Manter `NIGHTLY_MCP_ENABLED=true`
   e `NIGHTLY_MCP_PAIRING_ENABLED=true`. Habilitar
   `NIGHTLY_MCP_PROPOSALS_ENABLED=true` apenas para testar propostas. O
   `NIGHTLY_MCP_OAUTH_ENABLED=false` desabilita somente OAuth MCP remoto, não
   o login Microsoft. O Nginx já deve encaminhar `/api/v1/mcp/pair/*` e `/mcp`.
3. Baixar novamente o Superguia e o conector, autorizar `cluster_read` no
   navegador com conta admin, recarregar a IA, chamar `list_live_resources`.
   Conferir inventário com o Proxmox; nenhuma alteração neste teste.
4. Autorizar `cluster_propose`, verificar 18 tools e criar proposta somente
   para guest de laboratório sem projeto. Conferir status pending e ausência
   de alteração antes da aprovação. Rejeitar a primeira proposta; aprovar
   uma segunda somente após conferir alvo e impacto.
5. Com estudante, tentar escopo administrativo e confirmar rejeição. O
   pareamento regular continua com 7/15 ferramentas e sem acesso a guests
   externos. Revogar conexões de teste ao terminar.
