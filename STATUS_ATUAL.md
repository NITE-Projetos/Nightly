# Nightly — Status atual

**Atualizado em:** 24/12/2026
**Repositório:** `NITE-Projetos/Nightly` (`main`)
**Escopo em foco:** Entrega 2 — provisionamento OpenTofu e operações Day-2

## Visão geral

O Nightly é a PaaS interna do NITE sobre Proxmox. A Entrega 2 tem provisionamento de LXC e VM por módulos OpenTofu, aprovação humana antes das alterações no cluster, alocação central de VMID e ações Day-2. O fluxo foi exercitado com recursos de teste no Proxmox, mas a entrega **ainda não está concluída**: SSH em LXC falhou, resize não foi validado ponta a ponta e a correção de CPU para VM ainda precisa ser testada no host.

Nenhuma ação neste documento autoriza alterações adicionais no cluster. Testes futuros de apply devem continuar limitados a recursos descartáveis e aprovados pela pessoa responsável.

## Entregas

| Entrega | Estado atual |
| --- | --- |
| **1 — Fundação, cotas/fila e dashboard read-only** | Base implementada no monorepo e usada pelas entregas seguintes. Não foi feita uma nova auditoria integral de todos os critérios da Entrega 1 nesta rodada. |
| **2 — OpenTofu, provisionamento e Day-2** | Parcialmente validada. LXC criar/ligar/desligar/excluir funcionaram em teste anterior. VM foi criada, mas seu primeiro start falhou por incompatibilidade de CPU; a configuração foi corrigida para `host`, ainda sem novo teste real. Resize foi adicionado à interface nesta rodada e aguarda validação. SSH foi configurado no fluxo, mas a porta 22 recusou conexão em dois containers. |
| **3 — Agente de IA operacional** | Há base de ferramentas e adaptadores no código. Comunicação real com Gemini/OpenAI não foi testada porque não há créditos/API disponíveis. Não considerar esta entrega validada. |
| **4 — GitHub App, deploy e proxy Caddy** | Não concluída nesta rodada. Webhooks, receitas de deploy e rotas Caddy continuam pendentes de implementação/validação de acordo com o escopo do projeto. |

## O que foi implementado ou corrigido

- Fluxo de proposta, plano OpenTofu e aprovação humana para operações de infraestrutura; o worker aplica o plano salvo associado à aprovação.
- Módulos OpenTofu para LXC e VM e uso de backend remoto PostgreSQL por padrão, com configuração S3 opcional.
- Reutilização de VMIDs após cancelamento/liberação, com migração `0003`.
- Exigência de plano salvo antes de executar uma aprovação, com migração `0004`.
- Campo de chave pública SSH no formulário/API para novos LXCs, propagado a `initialization.user_account.keys`; a chave privada não é enviada ao Nightly.
- Correção da sintaxe HCL gerada para a variável `ssh_public_key` (bloco multilinha).
- Ação de resize no frontend: permite informar vCPU, RAM e disco, cria uma solicitação de aprovação e bloqueia redução de disco na interface. O backend já impedia redução de disco.
- VM agora usa CPU `host` para expor as instruções disponíveis no processador Proxmox e priorizar desempenho, conforme decisão do NITE.
- Correções no ambiente local: inicialização do PostgreSQL, URL sem SSL quando apropriado, cache de plugins OpenTofu e inicialização do frontend no Windows.

## Resultados observados no ambiente

### LXC e acesso SSH

- Criação, ligar, desligar e exclusão de LXC foram confirmadas pelo responsável do projeto.
- Após adicionar a chave SSH, foram criados dois containers, mas conexões a `10.77.1.175:22` e `10.77.1.241:22` retornaram **Connection refused**.
- O código injeta a chave pública no usuário `root` do container. Isso não instala nem inicia, por si só, um servidor SSH. É necessário confirmar se o template usado tem `sshd` instalado, ativo e ouvindo na porta 22, além de verificar firewall/rede. O acesso configurado é `root` dentro do LXC do estudante; não concede acesso administrativo ao Proxmox.
- O campo de chave foi implementado para criação de LXC. Não há fluxo de instalação de chave em container existente nem provisionamento SSH automático de VM.

### VMs

- A criação de VM funcionou, mas o start falhou porque o tipo de CPU `x86-64-v2-AES` solicitava flags ausentes no host: SSE4.1, SSE4.2, POPCNT e AES.
- O módulo foi alterado para `cpu.type = "host"`. Isso deve evitar a solicitação de flags inexistentes e maximizar desempenho no nó atual; precisa ser confirmado com uma nova VM de teste.
- `host` pode reduzir a portabilidade de migração entre nós com CPUs diferentes. Confirmar compatibilidade entre os nós antes de depender de live migration.
- O módulo de VM atual recebe ISO; instalação do sistema operacional e acesso SSH por cloud-init ainda não fazem parte do caminho automatizado validado.

### Resize

- A API/backend aceitavam `resize_resource`, porém a tela de recursos não tinha botão/campos para disparar a ação. A interface agora solicita vCPU, RAM e disco e envia para `/approvals`.
- A execução só acontece após gerar/revisar o plano e aprovar a solicitação. Ainda falta confirmar resize real, atualização de cotas/alocação, estado OpenTofu e comportamento de erro/retry no Proxmox.
- Redução de disco permanece bloqueada.

### OpenTofu e aprovação

- Foi observado que cancelar/rejeitar uma criação mantinha conflito de VMID; a migração e o allocator foram atualizados para liberar/reutilizar IDs.
- A execução de apply foi vinculada ao arquivo de plano salvo da aprovação, para que a aprovação aplique o plano revisado e não gere outro plano implicitamente.
- Para validar essas correções no banco local existente, reinicie API e worker para executar as migrações `0003` e `0004`. Planos antigos devem ser refeitos antes da aprovação.

## Verificações feitas nesta rodada

- `cargo check --workspace` — passou.
- TypeScript: `node apps/web/node_modules/typescript/bin/tsc --noEmit -p apps/web/tsconfig.json` — passou.
- OpenTofu: `tofu fmt -check -recursive infra/tofu` — passou após formatar o módulo VM.
- Não foi executado apply nem feita alteração no Proxmox nesta rodada.
- Testes de provedores de IA foram adiados por falta de créditos. O ajuste de VM, SSH e resize ainda precisam de verificação funcional no ambiente de teste.

## Próximos passos para fechar a Entrega 2

1. Reiniciar API e worker; confirmar que as migrações `0003` e `0004` foram aplicadas.
2. Inspecionar dentro de um LXC se o serviço SSH existe e está ouvindo na porta 22. Se o template não trouxer servidor SSH, escolher e preparar um template aprovado que o instale/ative, mantendo a chave pública como método de autenticação. Recriar apenas um LXC descartável para validar login com a chave privada correspondente.
3. Criar uma VM descartável com o módulo atualizado e confirmar que ela inicia usando CPU `host`; registrar o resultado e o nó utilizado.
4. Na UI, propor um resize, revisar o plano, aprovar e confirmar CPU/RAM/disco, cota e estado no Proxmox/Nightly. Também testar valores inválidos e redução de disco.
5. Confirmar restart e a trava de aprovação para create, resize, start, shutdown, restart e delete.
6. Testar rejeição/cancelamento e reutilização de VMID, além de verificar que usuários comuns não conseguem ler/operar recursos fora do tenant/projeto nem aprovar sem a permissão apropriada.
7. Marcar a Entrega 2 como concluída só após os testes acima e registrar evidências sem incluir tokens, senhas ou chaves privadas.

## Como retomar

1. Leia este arquivo e `NITE_PaaS_IA_Requisitos_Tecnicos.md`.
2. No Windows, reinicie o stack local com `pwsh -NoProfile -ExecutionPolicy Bypass -File scripts/dev.ps1`.
3. Use um LXC e uma VM descartáveis, seguindo a aprovação humana do Nightly. Não use apply direto no Proxmox fora desse fluxo.
4. Depois dos testes da Entrega 2, avance para a Entrega 3; a chamada aos provedores de IA pode continuar desabilitada enquanto não houver créditos, e então siga para a Entrega 4.

## Arquivos relevantes

- `crates/infrastructure/src/tofu.rs` — workspace e planos OpenTofu salvos por aprovação.
- `crates/infrastructure/src/db/vmid.rs` — alocação/reutilização central de VMID.
- `crates/queue/src/lib.rs` — execução das operações aprovadas.
- `infra/tofu/modules/lxc/` — módulo LXC e chave pública SSH.
- `infra/tofu/modules/vm/` — módulo VM e modelo de CPU.
- `apps/web/src/app/resources/page.tsx` — proposta de recurso e ações Day-2, incluindo resize.
- `migrations/0003_reusable_released_vmids.sql` e `migrations/0004_require_saved_approval_plans.sql` — correções de VMID e plano aprovado.
