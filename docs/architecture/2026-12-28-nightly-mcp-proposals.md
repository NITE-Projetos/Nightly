# MCP — propostas operacionais

O MCP continua em `/mcp`, via HTTPS e o proxy Nginx existente. Não exige acesso
direto da IA ao Proxmox, ao PostgreSQL ou ao agente de IA nativo.

## Escopos e implantação

- A migração 0013 acrescenta `scope` à tabela `mcp_read_tokens`; o padrão é
  `read`, inclusive para tokens já emitidos.
- `NIGHTLY_MCP_ENABLED=true` mantém as sete consultas existentes.
- `NIGHTLY_MCP_PROPOSALS_ENABLED=true` habilita emissão explícita do escopo
  `propose` em IA Operacional. O padrão é false. OAuth permanece somente leitura.
- O token manual ainda expira em sete dias e sua substituição revoga o token
  anterior. O token com propostas não concede administração do cluster.
- A API verifica permissões, projetos próprios/compartilhados e cotas.
  As propostas reutilizam a reserva de cota e aprovação humana existentes.
  Não há ferramentas de aprovação, shell, alteração de rede ou acesso a
  inventário global. A criação usa DHCP e opções do catálogo Proxmox.
- O portal deve continuar sendo usado para revisar e aprovar. Somente depois
  da aprovação o fluxo de execução existente pode operar no datacenter.
- As propostas são auditadas como `mcp_proposal_created` na mesma transação;
  chamadas MCP também registram `mcp_read` ou `mcp_propose`.

## Contrato

Token read: 7 ferramentas. Token propose com a flag habilitada: 15 ferramentas.

| Ferramenta adicional | Efeito |
| --- | --- |
| list_provisioning_options | Catálogo de provisionamento (sem hóspedes ou endereços IP) |
| propose_create_lxc | Solicita criação de LXC |
| propose_create_vm | Solicita criação de VM a partir de template |
| propose_start_resource | Solicita ligar |
| propose_shutdown_resource | Solicita desligar |
| propose_restart_resource | Solicita reiniciar |
| propose_resize_resource | Solicita alterar dimensões |
| propose_delete_resource | Solicita excluir |

As alterações retornam `approval_id`, `resource_id`, `project_id` e status
pendente; isso não significa execução. Solicitações repetidas para a mesma
operação/recurso pendente são bloqueadas. O catálogo não expõe IPs, gateways,
tokens, planos ou credenciais.

## Roteiro de homologação

1. Backup do PostgreSQL, compilar API/worker/web, manter a flag de propostas
   desabilitada, parar serviços no período de manutenção e aplicar a migração
   com `nightly-api --migrate-only` conforme o procedimento de implantação.
2. Verificar `SELECT version, success FROM _sqlx_migrations WHERE version=13;`.
   Reiniciar os serviços e validar as sete ferramentas com o token antigo.
3. Habilitar a flag de propostas no ambiente da API, reiniciar a API e emitir
   um token com propostas na página de IA Operacional. Atualizar o token do
   cliente MCP e conferir o catálogo de 15 ferramentas.
4. Criar um projeto privado de homologação por estudante, A e B; utilizar
   credenciais individuais e nunca compartilhar tokens. Cada um deve ver só
   seus próprios projetos, recursos, telemetria, cotas, tarefas e aprovações.
5. Consultar um projeto privado de B pelo UUID usando o token de A, e vice-versa.
   Usar também UUID de tarefa e recurso alheios em consultas e propostas.
   Esperado: erro MCP e nenhuma aprovação/reserva criada. Repetir com token de
   administrador (o MCP permanece downscoped).
6. Com A, consultar opções de provisionamento e solicitar um LXC pequeno
   dentro da cota. Conferir status pendente no portal, reserva de cota e ausência
   do LXC na telemetria antes de aprovação humana. Rejeitar a primeira proposta
   para validar liberação da reserva. Depois, se desejado, aprovar uma segunda
   proposta para um LXC descartável. Testar start, shutdown, restart, resize e
   delete separadamente, revisando cada proposta e tarefa antes da seguinte.
   Testar VM só com conta que tenha cota e template compatível.
7. Emitir novamente token de leitura e confirmar catálogo de sete ferramentas,
   falha do token anterior e rejeição de chamadas diretas a ferramentas propose.
   A flag pode ser desligada a qualquer momento para bloquear novas propostas.
   Propostas já criadas continuam sujeitas ao fluxo normal de aprovação.

Não executar testes automatizados de integração apontando para o banco online.
Utilizar um PostgreSQL de teste separado (`TEST_DATABASE_URL`).
