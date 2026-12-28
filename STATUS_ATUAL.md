# Nightly — Status atual

**Atualizado em:** 26/12/2026
**Repositório:** `NITE-Projetos/Nightly` (`main`)
**Escopo em foco:** identidade Microsoft, dois perfis e cotas individuais; IA adiada a pedido do usuário

## Visão geral

O Nightly é a PaaS interna do NITE sobre Proxmox. A Entrega 2 tem provisionamento de LXC e VM por módulos OpenTofu, aprovação humana antes das alterações no cluster, alocação central de VMID, reconciliação de operações interrompidas, descoberta automática de IPv4, sincronização de exclusões externas no Proxmox e ações Day-2. O fluxo LXC com SSH foi validado no Debian e no Alpine conforme evidências abaixo. O usuário validou manualmente um clone do `debian-template` com Cloud-Init, SSH e Guest Agent e confirmou que a criação, um resize e a sequência posterior de ações pelo Nightly funcionaram. Ainda faltam registrar VMID, IDs de tarefas, dimensões e estados observados desses testes.

Nenhuma exclusão é autorizada ou executada sem solicitação explícita. Testes futuros de apply devem continuar limitados a recursos descartáveis e aprovados pela pessoa responsável.

## Entregas

| Entrega | Estado atual |
| --- | --- |
| **1 — Fundação, cotas/fila e dashboard read-only** | Base implementada no monorepo e usada pelas entregas seguintes. Não foi feita uma nova auditoria integral de todos os critérios da Entrega 1 nesta rodada. |
| **2 — OpenTofu, provisionamento e Day-2** | Funcionalmente validada pelo usuário para criação, resize e sequência de ações na VM descartável pelo Nightly, além dos testes anteriores de LXC. Faltam evidências detalhadas das tarefas, cotas, estado OpenTofu e CPU `host`; os cenários de falha/reconciliação seguem cobertos apenas por testes locais. |
| **3 — Agente de IA operacional** | Há base de ferramentas e adaptadores no código. A ferramenta `create_vm` usa a mesma validação de template, nó e disco que a API. O usuário pediu para pular os testes da IA até ter tokens de API e não quer simulações de provedor. Entrega permanece não validada. |
| **4 — GitHub App, deploy e proxy Caddy** | Não concluída nesta rodada. Webhooks, receitas de deploy e rotas Caddy continuam pendentes de implementação/validação de acordo com o escopo do projeto. |

## Identidade e permissões — 25/12/2026

- Papéis consolidados em `admin` e `user`. A migração `0008_two_identity_roles.sql` preserva antigos `platform_admin` como `admin` e converte os demais papéis legados em `user`. `0009_individual_quota_indexes.sql` acrescenta índices para consumo por usuário. O e-mail de `BOOTSTRAP_ADMIN_EMAIL` continua sendo promovido a admin e não pode ser rebaixado; o último admin ativo também não pode ser rebaixado.
- Login de produção continua via Microsoft Entra ID. O callback exige token assinado para o tenant configurado, claim `tid` igual a `ENTRA_TENANT_ID` e e-mail `@unijorge.com.br`. Não cria sessão para e-mail ausente, domínio externo ou tenant divergente. Produção exige configuração Entra e e-mail do admin inicial institucional. O login de desenvolvimento continua limitado a `APP_ENV=development`, bypass habilitado e bind em loopback; sessões desse login não são aceitas fora desse modo.
- Admin pode ler a visão global do cluster e administrar usuários, papéis, cotas do tenant, cotas individuais e vínculos a projetos na nova tela **Usuários**. Mudanças de papel e de cota individual são auditadas na mesma transação de banco e passam a valer nas sessões existentes porque o papel é lido do banco a cada requisição.
- Usuário comum pode criar projetos e gerenciar recursos dos projetos que criou ou aos quais recebeu acesso, dentro das cotas. Vê sua cota individual em leitura, IA e seu histórico, tarefas/aprovações e auditoria limitadas aos projetos acessíveis. Não pode editar cotas, gerenciar usuários, sincronizar nem visualizar a saúde global do cluster. A tela de recursos usa `/api/v1/resources/live` para mostrar somente a telemetria dos guests gerenciados nos projetos acessíveis. A rota global `/cluster/overview` exige admin.
- A admissão de criação e resize verifica separadamente o teto agregado do tenant, a cota do criador do recurso e a cota do projeto. O resize feito por outro membro continua consumindo a cota do criador. A cota individual sem política própria herda o teto do tenant, mas cada admin pode definir valores menores por conta na tela **Usuários**. O usuário vê sua própria alocação e reserva em `/api/v1/quotas`.
- Testes locais: `cargo test --locked --workspace` passou em PostgreSQL isolado, inclusive separação de reservas entre dois usuários, teto do tenant, proteção do admin inicial/último admin, isolamento por projeto e as regressões de fila/infraestrutura. Teste HTTP com API local e destino Proxmox em loopback confirmou 403 para usuário em `/admin/users` e `/cluster/overview`, leitura de cota própria, edição de cota apenas por admin, projeto invisível a outro usuário antes da concessão e visível depois, e promoção/rebaixamento refletidos na sessão aberta. `cargo check --locked --workspace`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, TypeScript, formatação e `git diff --check` passaram. O banco de teste e a instância local da API foram encerrados/removidos após a verificação. Nenhuma chamada ou alteração foi feita no Proxmox real.
- Pendente de homologação: entrar com uma segunda conta Microsoft real do tenant `unijorge.com.br`, conferir perfil `user`, atribuir cota/projeto com o admin e confirmar isolamento na interface. O callback Microsoft real não foi exercitado nesta rodada. Reiniciar API e worker juntos para usar o novo contrato; as migrações 0008 e 0009 já foram aplicadas no PostgreSQL local.

### Correção da migração de papéis — 26/12/2026

- O primeiro `scripts/dev.ps1` após a implementação falhou na migração 0008 porque o SQL tentava gravar `admin`/`user` antes de remover o `CHECK` que só aceitava os cinco papéis antigos. A transação da migração falhou sem converter os dados: o banco local ainda registrava a versão 7 e continha três `platform_admin` e um `viewer`.
- A migração 0008 agora remove o `CHECK` antigo, converte os papéis e instala o novo `CHECK`, nessa ordem. Em banco local descartável com `platform_admin` e `viewer`, resultou em um `admin` e um `user`; a migração 0009 de índices também passou.
- Antes de aplicar no banco local `nightly`, foi criado backup em `.dev/nightly-before-identity-20261226.dump`. `nightly-api.exe --migrate-only` aplicou 0008/0009 sem iniciar API, worker ou acessar o Proxmox. Leitura posterior confirmou versões 8 e 9 com sucesso, três `admin`, um `user` e restrição somente `admin`/`user`. O banco descartável foi removido.
- `scripts/dev.ps1` agora roda `--migrate-only` depois do build e antes de iniciar serviços. Se uma migração falhar, encerra com erro claro sem iniciar API, worker ou web. O laço de supervisão também informa qual processo terminou, evitando o erro secundário de `Wait-Process` sobre um PID já encerrado. A sintaxe PowerShell e a compilação da API passaram. O script completo não foi executado pelo assistente, pois ele inicia o worker com token real de provisionamento.

### Bootstrap do administrador e retorno 401 — 26/12/2026

- Verificação HTTP local: `/api/v1/auth/config` respondeu 200 e `/api/v1/me` respondeu 401 sem cookie de sessão. Esse 401 é o sinal esperado para a interface redirecionar uma visita anônima a `/login`; não indica falha do PostgreSQL nem perda do administrador.
- No banco local havia quatro identidades: a conta Microsoft `2230106559@unijorge.com.br` e três contas `nightly-dev-local` de testes (uma delas com o mesmo e-mail). Nenhuma tinha sessão ativa. Antes do ajuste, três identidades estavam como `admin`.
- Backup local criado em `.dev/nightly-before-admin-cleanup-20261226.dump`. Em transação no PostgreSQL local, as contas `nightly-dev-local` foram rebaixadas para `user` e suas sessões removidas. Leitura posterior confirmou **exatamente um admin**, a identidade Microsoft `2230106559@unijorge.com.br`.
- O bootstrap de inicialização agora ignora identidades `nightly-dev-local` com o mesmo e-mail. Teste de regressão no PostgreSQL de testes confirmou que somente a identidade Microsoft é promovida. `NIGHTLY_DEV_AUTH_BYPASS=false` no `.env` local e no `.env.example`; `scripts/dev.ps1` mostra `http://localhost:3000/login`, alinhado ao callback Entra configurado em `localhost`.
- API e worker já estavam em execução antes da mudança no `.env`; é necessário reiniciar o stack local para carregarem o bypass desativado e a nova proteção do bootstrap. O assistente não reiniciou o worker nem acessou o Proxmox. O login real Microsoft deve ser conferido no navegador após o reinício.
- Durante o diagnóstico, um comando imprimiu o valor de `ENTRA_CLIENT_SECRET` na saída da ferramenta. O segredo não foi repetido neste documento; deve ser rotacionado no Microsoft Entra ID antes da publicação.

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
- **Causa do prompt de senha no Alpine sem PAM e correção:** no template oficial `alpine-*-default`, o OpenSSH é compilado sem PAM e recusa login por chave pública quando `/etc/shadow` não possui hash válido (nem `!` nem `*` destravam a conta), fazendo o cliente cair no prompt de senha. O módulo LXC e o `OpenTofuRunner` foram atualizados para injetar uma senha aleatória criptográfica efêmera (256 bits) via variável sensível `TF_VAR_root_unlock_password` em `initialization.user_account.password` somente no ambiente do processo `tofu` (sem gravar em `terraform.tfvars.json`). O modal **Criar recurso** também passou a exibir aviso discreto quando um template `alpine-*-default` (sem `openssh`) é selecionado. Ainda é necessário usar um template com `openssh` pré-instalado (ex.: `debian-standard` ou template Alpine customizado do NITE) e homologar o login SSH real em janela autorizada.

### VMs

- A criação de VM funcionou, mas o start falhou porque o tipo de CPU `x86-64-v2-AES` solicitava flags ausentes no host: SSE4.1, SSE4.2, POPCNT e AES.
- O módulo foi alterado para `cpu.type = "host"`. Isso deve evitar a solicitação de flags inexistentes e maximizar desempenho no nó atual; precisa ser confirmado com uma nova VM de teste.
- `host` pode reduzir a portabilidade de migração entre nós com CPUs diferentes. Confirmar compatibilidade entre os nós antes de depender de live migration.
- O módulo de VM passou a aceitar um template Proxmox para clone completo com Cloud-Init e SSH por chave. O caminho legado de ISO permanece somente para planos anteriores; a interface oferece templates de VM. O usuário confirmou posteriormente que o clone pelo Nightly funcionou no cluster; os detalhes da execução ainda não foram registrados.

### Resize

- A API/backend aceitavam `resize_resource`, porém a tela de recursos não tinha botão/campos para disparar a ação. A interface agora solicita vCPU, RAM e disco e envia para `/approvals`.
- A execução só acontece após gerar/revisar o plano e aprovar a solicitação. O usuário confirmou posteriormente que um resize real funcionou. Ainda faltam registrar quais dimensões foram alteradas, a atualização de cotas/alocação, o estado OpenTofu e o comportamento de erro/retry no Proxmox.
- Redução de disco permanece bloqueada.
- Criação e resize usam a mesma reserva transacional no PostgreSQL. A proposta bloqueia o tenant antes de avaliar a cota. Resize reserva apenas o aumento em cada dimensão, e a alocação anterior continua contabilizada até a confirmação do worker. Uma segunda proposta de resize para o mesmo recurso aguarda a resolução da primeira (a API responde com conflito).
- O resize do LXC recupera a chave pública da proposta de criação e mantém os parâmetros de rede. O módulo OpenTofu preserva os blocos de inicialização e interface do container existente e o estado de energia. O worker conserva o último estado de energia registrado ao atualizar as dimensões ou registrar uma falha de resize.
- A migração `0006_resize_reservations.sql` invalida prévias pendentes de resize e mantém as reservas de trabalhos já aprovados até confirmação ou liberação. Antes de atualizar um ambiente com resize antigo **já aprovado** na fila, reconcilie a tarefa e o plano salvo. Em caso de falha parcial, a reserva de resize continua contabilizada até reconciliação.
- Teste local em `nightly_test`: dois projetos de um tenant com teto de três vCPUs e uma já alocada disputaram as duas restantes. Uma criação e um resize pediram duas vCPUs cada. Apenas uma operação foi admitida e o total reservado ficou em duas vCPUs. O teste também verificou chave, CIDR, bridge, estado desligado e conflito com outro resize pendente. O Proxmox real não foi acessado nesta rodada.

### OpenTofu e aprovação

- Foi observado que cancelar/rejeitar uma criação mantinha conflito de VMID; a migração e o allocator foram atualizados para liberar/reutilizar IDs.
- A execução de apply foi vinculada ao arquivo de plano salvo da aprovação, para que a aprovação aplique o plano revisado e não gere outro plano implicitamente.
- Na retomada, a migração `0005` vinculou cada plano à tarefa que o gerou. A interface envia esse identificador ao aprovar, a API rejeita uma revisão substituída e o worker usa o arquivo daquela tarefa. Arquivos de revisões diferentes têm nomes distintos e um resultado atrasado não substitui a revisão atual.
- Atualize API e worker juntos antes de retomar o provisionamento. Gere uma nova prévia para solicitações pendentes com planos anteriores à `0005`. Se houver execução OpenTofu antiga já aprovada e ainda pendente na fila, revise o estado e abra uma nova solicitação pelos fluxos do Nightly. A versão atual exige um plano vinculado também no worker.

## Verificações feitas nesta rodada

- `cargo check --workspace` — passou.
- TypeScript: `node apps/web/node_modules/typescript/bin/tsc --noEmit -p apps/web/tsconfig.json` — passou.
- OpenTofu: `tofu fmt -check -recursive infra/tofu` — passou após formatar o módulo VM.
- Não foi executado apply nem feita alteração no Proxmox nesta rodada.
- Testes de provedores de IA foram adiados por falta de créditos. O ajuste de VM, SSH e resize ainda precisam de verificação funcional no ambiente de teste.

## Reconciliação de operações interrompidas e redesign da interface (24/12/2026)

### Revisão da retomada

- Removido o atalho de criação que encerrava a tarefa usando somente `resource_allocations`. Mesmo quando já existe alocação local, o worker consulta o guest e o estado OpenTofu antes de concluir ou considerar uma nova execução. Isso protege a retomada após uma gravação parcial no banco.
- Se a inspeção remota ou o estado OpenTofu permanecerem inconclusivos, a tarefa de execução aprovada permanece em `running` com erro registrado e reserva retida. O reconciliador volta a consultá-la após o intervalo de espera. Criação com ausência remota confirmada, estado OpenTofu vazio e reserva liberada termina em `failed`. Uma reconciliação bem-sucedida limpa o erro anterior. O teste `uncertain_remote_state_remains_eligible_for_reconciliation` simula indisponibilidade temporária do Proxmox e retorno do guest já criado.
- Testes de integração continuam restritos ao PostgreSQL `nightly_test`, a servidor HTTP de loopback e a OpenTofu simulado. A confirmação do comportamento no cluster real continua dependente da homologação com recursos descartáveis aprovados.
- Verificação desta retomada: `cargo test --locked -p nightly-queue --lib` passou com os cinco testes do worker, incluindo a nova indisponibilidade temporária. `cargo check --locked --workspace`, `cargo clippy --locked --workspace --all-targets -- -D warnings` e `cargo fmt --all -- --check` passaram. Para repetir os testes locais, inicialize o PostgreSQL de desenvolvimento conforme `scripts/dev-db.ps1` e use `TEST_DATABASE_URL` apontando para `nightly_test`.

Nenhuma chamada ou alteração foi executada contra o cluster Proxmox real (`10.77.0.1` / `10.77.0.2`). Todos os testes desta rodada usaram exclusivamente PostgreSQL local (`nightly_test` na porta `5433`), servidores HTTP simulados em loopback (`127.0.0.1:0`) e um simulador local do binário OpenTofu em diretório temporário.

### Worker e reconciliação de estado

- **Inspeção remota antes de agir:** `ProxmoxProvisionClient::inspect_guest` lê `config` e `status/current` do guest no Proxmox (e, quando ausente no nó, confirma `cluster/nextid?vmid=...`), distinguindo `Absent`, `ManagedMatch` (com vCPU, RAM, disco `rootfs`/`scsi0`, estado de energia e `lock`) e `ForeignGuest`. Erros HTTP/rede permanecem indeterminados.
- **Estado OpenTofu e checkpoints:** adicionados `state_has_managed_resources`, `pull_state`, `import_existing` e `refresh_state` em `crates/infrastructure/src/tofu.rs`, além de `save_task_checkpoint` em `crates/infrastructure/src/db/tasks.rs`.
- **Proteção contra repetição e liberação indevida de cota:**
  - `create_lxc` / `create_vm`: antes de executar `apply`, confere se o guest já existe com a identificação `Nightly managed (resource_id=...)` (importando o estado OpenTofu se preciso e comitando a reserva sem repetir `apply`). Se `apply` falhar ou for interrompido, a reserva de cota e o VMID **só** são liberados por `fail_uncreated_resource_and_release` quando Proxmox confirma `Absent` e o estado OpenTofu está vazio; em falha parcial, lock ativo ou indisponibilidade, a reserva e o VMID permanecem retidos. Ao liberar por ausência confirmada, `resources.vmid` é limpo para `NULL` (evitando conflito no índice único `idx_resources_active_vmid_unique` quando o VMID for reutilizado; o valor tentado permanece em `approvals.normalized_params`).
  - `resize_resource`: se as dimensões alvo já refletem no Proxmox após interrupção, reconcilia `resource_allocations` e comita a reserva delta sem reaplicar o `.tfplan` antigo (com `refresh-only` quando há estado gerenciado). Se houver alteração parcial, lock ou erro de inspeção, mantém a reserva ativa.
  - `delete_resource`: se o guest já estiver `Absent`, conclui `mark_resource_deleted` (liberando alocação, VMID e eventuais reservas ativas ligadas ao recurso) sem repetir destroy.
  - Ações de energia (`start_resource`, `shutdown_resource`, `restart_resource`): reutilizam `in_flight_upid` salvo em checkpoint ou reconciliam se o estado de energia desejado já foi atingido, evitando `POST` duplicado.
- **Orfandade e reinício do worker:** `run_worker` registra um `worker_id` único por processo no Apalis (evitando `WorkerAlreadyExists` após queda abrupta). `recover_stale_tasks` exclui `execute_approved_action` para não marcar execuções interrompidas como `failed` sem reconciliação. `reconcile_interrupted_executions` roda no loop de 5s para tarefas `execute_approved_action` paradas em `running` sem lock ativo no Apalis. `mark_task_failed` nunca sobrescreve tarefa já `succeeded`. `allocate_next_vmid` também ignora VMIDs presentes em `resources` ativos.
- **Testes locais em `nightly_test`:**
  - `worker_crash_after_remote_create_reconciles_without_repeating_apply_or_releasing_quota` — passou (`apply` chamado 0x, reserva `committed`, alocação gravada, VMID `allocated`, tarefa `succeeded`).
  - `failed_or_interrupted_apply_checks_remote_state_before_releasing_quota` — passou (Caso A: estado parcial mantém reserva `active` e bloqueia proposta concorrente por `QuotaExceeded`; Caso B: ausência confirmada no Proxmox e estado vazio libera reserva e VMID e valida reuso sem erro `23505`; Caso C: queda antes da criação executa `apply` 1x e comita reserva).
  - `interrupted_resize_and_delete_reconcile_against_remote_state` — passou (resize não reaplica `.tfplan`; delete com guest ausente marca `deleted`, remove alocação e libera VMID).
  - `approved_task_missing_from_apalis_is_recovered_once` ajustado para usar VMID acima de 500 e encerrar o recurso sintético como `deleted` (as duas linhas órfãs de teste `455` e `456` em `nightly_test` foram limpas).

### Redesign da tela de Recursos e confirmação inline

- **Foco em VMs e LXCs criados (`apps/web/src/app/resources/page.tsx`):** removido o formulário fixo lateral; a tela agora destaca os recursos criados em cards com KPIs (total/ativos, LXCs, VMs, capacidade alocada), filtros por tipo/projeto/busca, telemetria do inventário read-only e botões claros (`Iniciar`, `Desligar`, `Reiniciar`, `Redimensionar`, `Excluir`).
- **Confirmação nos próprios modais (`<dialog>` nativo):** o fluxo `"Criar recurso"` substitui `"Enviar para Aprovação"` por duas etapas dentro do mesmo modal (configurar → revisar e confirmar, validando automaticamente o plano e permitindo expandir os detalhes técnicos apenas se desejado). Ações Day-2 (`resize`, energia e exclusão) e solicitações pendentes originadas externamente (como IA) também usam modais nativos `<dialog>` com confirmação inline e liberação automática via rejeição caso o usuário cancele antes de confirmar.
- **Remoção da página dedicada `/approvals` e histórico separado:** item `"Aprovações"` removido da barra lateral (`apps/web/src/components/app-shell.tsx`) e rota `/approvals` (`apps/web/src/app/approvals/page.tsx`) redirecionada para `/resources`. A rota `/audit` (`"Histórico"`) foi ampliada com **Histórico de Operações** separado, mantendo respostas técnicas (`plan_output`, `decision_note`, `result`/`error_message`) recolhidas em `"Ver detalhes"`, além das tabelas de tarefas e auditoria append-only.
- **Observação de segurança:** a confirmação humana e o plano OpenTofu continuam sendo exigidos e validados pelo backend/worker; a mudança removeu a página separada sem remover o gate transacional.

## Descoberta de IPv4, sincronização com Proxmox, UX de conexão e teste E2E SSH (24/12/2026)

### Descoberta de IPv4 e reconciliação automática com o Proxmox

- **Coleta read-only de IPv4 (`crates/infrastructure/src/proxmox.rs`):** `ProxmoxReadOnlyClient::fetch_guest_ipv4` consulta via HTTP `GET` o endpoint `/api2/json/nodes/{node}/lxc/{vmid}/interfaces` para LXC e, em melhor esforço, `/api2/json/nodes/{node}/qemu/{vmid}/agent/network-get-interfaces` para VMs, com cache em memória de TTL 10s (`GuestIpCache`, limpo em `refresh()`).
- **Polling pós-boot (`crates/queue/src/lib.rs`):** `poll_and_store_guest_ipv4` roda após criação, inicialização e reinício para preencher `resources.ipv4_address` assim que o guest recebe IP via DHCP.
- **Reconciliação de estado com o cluster (`crates/infrastructure/src/db/resources.rs`):** `reconcile_resources_with_cluster` atualiza drift de energia/nó, descobre IPv4 em tempo real e marca guests removidos diretamente no Proxmox como `deleted` (gravando o evento de auditoria `resource_deleted_externally_in_proxmox`) quando o cluster está `Connected`, o nó está `online` e não há criação pendente/em fila/em execução. Conectada a `GET /api/v1/resources`, `GET /api/v1/projects/{project_id}/resources` (`services/api/src/routes.rs`) e ao ciclo periódico `SyncClusterInventory`.
- **Correção no OpenTofu (`crates/infrastructure/src/tofu.rs`):** `TF_VAR_root_unlock_password` passou a ser injetado **apenas** em `generate_plan` (`tofu plan`), garantindo que `tofu apply` utilize o valor selado no arquivo `.tfplan` sem erro de divergência de variável (`Mismatch between input and plan variable value`) e mantendo `/etc/shadow` desbloqueado para autenticação SSH por chave pública.

### Interface de conexão (IPv4 e instruções limpas)

- **`apps/web/src/app/resources/page.tsx`:** os cards de VMs e LXCs exibem o IPv4 real descoberto (com botão de copiar), botão **Conectar** que abre um modal nativo `<dialog>` com instruções de acesso (`ssh root@<IP>`) e o fluxo **Criar recurso** agora termina diretamente na etapa de conexão com instruções limpas para o usuário, sem expor despejos técnicos de OpenTofu ou aprovação.

### Verificações e teste E2E real no Proxmox (via VPN)

- **Qualidade local:** `cargo test --locked --workspace` (incluindo `cluster_reconciliation_marks_externally_deleted_guest_and_populates_lxc_ipv4`), `cargo fmt --all -- --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, `tsc --noEmit` em `apps/web`, `tofu fmt -check -recursive infra/tofu` e `cargo build --locked --bins` passaram. Os binários `nightly-api.exe` e `nightly-worker.exe` foram recompilados e reiniciados.
- **Reconciliação confirmada no ambiente real:**
  - `vm-teste` (VMID `106`, `datacenter01`, `vm`) foi automaticamente reconciliada para `deleted`.
  - `api-teste` (VMID `205`, `datacenter01`, `lxc`) teve `ipv4_address` atualizado de `"dhcp"` para `10.77.1.206`.
- **Teste E2E de criação LXC + SSH sem senha:**
  - Criado container mínimo `nightly-ssh-test` (VMID `206`, `datacenter01`, template `local:vztmpl/debian-13-standard_13.6-1_amd64.tar.zst`, `1 vCPU`, `256 MiB` RAM, `4 GiB` disco, `local-zfs`, `vmbr0`).
  - A primeira tentativa (antes da correção de `TF_VAR_root_unlock_password`) falhou no `apply` e foi automaticamente reconciliada como `failed` com `vmid = NULL`, liberando o VMID `206` e a reserva de cota.
  - A segunda execução (`resource_id = fb212113-e994-480e-a422-a49af1cd7b0a`) concluiu como `running` e descobriu automaticamente `ipv4_address = 10.77.1.170`.
  - Conexão verificada sem senha via VPN (`ssh -o BatchMode=yes root@10.77.1.170`) com saída `0`: `nightly-ssh-test`, `root`, `PRETTY_NAME="Debian GNU/Linux 13 (trixie)"` e `10.77.1.170/16` em `eth0`.
  - Nenhum recurso ou template foi apagado no Proxmox.

### Login SSH no template Alpine (evidência fornecida pelo usuário)

- No LXC Alpine `teste` (`10.77.1.135`), `rc-service sshd status` retornou `started`. A configuração efetiva mostrou `PermitRootLogin prohibit-password`, `PubkeyAuthentication yes` e `AuthorizedKeysFile .ssh/authorized_keys`.
- `/root`, `/root/.ssh` e `/root/.ssh/authorized_keys` pertencem a `root:root` e têm permissão `700`. A chave autorizada tem fingerprint ED25519 `SHA256:i7cJWek1eY+5iTps7nRfV5JaSY9w0pHiwcas6WSwYjU`.
- O log `ssh -vv -o IdentitiesOnly=yes -i C:\Users\Cupolo\.ssh\nightly_nite root@10.77.1.135` mostrou `Offering public key`, `Server accepts key` e `Authenticated ... using "publickey"`; o shell Alpine abriu e `hostname` retornou `teste`. O código de saída `130` decorreu de `Ctrl+C` na sessão interativa, após a autenticação bem-sucedida.
- As tentativas iniciais sem `-i` falharam. A evidência confirma que indicar explicitamente a chave privada correspondente resolve o acesso neste teste; não identifica por si só por que o cliente não a selecionou nas tentativas iniciais.
- Esta atualização registra somente a evidência apresentada pelo usuário. Não houve nova chamada nem alteração no Proxmox nesta rodada.

## Clone de VM Debian pelo Nightly (25/12/2026)

- O usuário confirmou que um clone manual de `debian-template`, armazenado em `local-zfs`, iniciou e aceitou SSH com Cloud-Init e QEMU Guest Agent ativo. O VMID do template não foi informado nesta conversa; o Nightly agora o descobre no catálogo por leitura da API Proxmox.
- O catálogo read-only consulta `/nodes/{node}/qemu`, lista apenas VMs com `template=1` e apresenta nome e VMID. A API aceita propostas novas de VM apenas para um template presente no nó escolhido e impede solicitar disco menor que o tamanho informado pelo template. O worker confere novamente o VMID de origem e o marcador `template` antes de gerar o plano e antes do apply.
- O módulo VM OpenTofu faz clone completo para o storage escolhido e configura Cloud-Init com DHCP, usuário e chave pública SSH informados no Nightly. Habilita o Guest Agent no clone. O caminho de ISO permanece no módulo para planos legados, mas não é mais apresentado para novas VMs na interface.
- O nome do usuário SSH fica registrado na proposta de criação e é exibido nos detalhes de conexão. Resize e exclusão preservam a chave, o usuário e a configuração de rede da proposta original ao materializar o estado OpenTofu.
- Validação local: `cargo check --locked --workspace`, `cargo test --locked --workspace` em PostgreSQL temporário isolado, `cargo clippy --locked --workspace --all-targets -- -D warnings`, `tsc --noEmit`, `cargo fmt --all -- --check`, `tofu fmt -check -recursive infra/tofu` e `tofu validate` dos módulos passaram. O teste OpenTofu usa o provider `bpg/proxmox` 0.127.0 em cache e verifica os parâmetros de clone gerados, sem aplicar. O teste HTTP local confirma que somente VMs marcadas como template entram no catálogo. A primeira tentativa da suíte completa em `nightly_test` encontrou um VMID fixo já existente de uma execução anterior; a suíte passou no banco novo, que foi removido após o teste.
- Não houve criação, alteração nem exclusão no Proxmox nesta implementação. O usuário confirmou posteriormente que a criação de VM pelo Nightly funcionou no teste dele. Ainda não foram informados VMID, nó, tarefa, IP, resultado do login SSH, cotas, reconciliação nem configuração de CPU desse clone; esses pontos permanecem sem evidência registrada.

### Próxima homologação na VM descartável

O usuário autorizou usar a VM criada pelo Nightly como alvo dos testes e informou que executará as ações pela interface. Antes de aprovar qualquer alteração, conferir no plano OpenTofu que o VMID e o nó são os da VM de teste e que não há destruição, substituição ou novo clone inesperado. Registrar os IDs das tarefas e o resultado em **Tarefas** e **Auditoria**.

O usuário confirmou que o resize funcionou. Ainda não informou se alterou CPU, RAM ou disco, nem os valores antes/depois, VMID ou ID da tarefa. Registrar esses dados quando disponíveis. O próximo teste é desligar, ligar e reiniciar pela interface; confirmar o estado observado e o SSH após cada retorno. A exclusão fica por último, após conferir cotas, estado e auditoria.

O usuário respondeu depois que **tudo funcionou** na sequência proposta. Não especificou os resultados de cada ação, inclusive se a exclusão foi executada; não inferir esses detalhes sem evidência. A Entrega 2 pode avançar para a Entrega 3 com essa validação funcional, mantendo como pendência o registro detalhado e os cenários de falha no cluster real.

## Início da Entrega 3 — validação das ferramentas de IA

- A revisão encontrou uma divergência entre os caminhos de criação de VM: a rota da API conferia se o template era de VM, estava no nó selecionado e cabia no disco solicitado; `create_vm` no agente de IA ainda não fazia essas verificações antes de propor a criação.
- A regra foi centralizada em `validate_vm_template_selection` no domínio e é chamada pela rota da API e pela ferramenta de IA. Uma seleção inválida retorna uma decisão negada da ferramenta, sem criar aprovação ou reservar cota/VMID. A execução no Proxmox continua dependente de plano e aprovação humana.
- Testes locais: `cargo test --locked -p nightly-domain -p nightly-ai --lib` passou (1 teste do domínio e 5 da IA). O novo teste cobre template correto, disco menor que o template, nó diferente e VMID de template inexistente. Nenhuma chamada a provedor de IA externo ou alteração no Proxmox foi feita.
- Próxima validação: exercitar o agente com um provedor simulado e PostgreSQL local, cobrindo ferramenta de leitura autorizada, bloqueio por RBAC/projeto, proposta válida de VM e rejeição de template inválido. Depois testar os adaptadores de provedores com respostas HTTP simuladas; chamadas reais aguardam configuração de credenciais/créditos.

1. Anotar VMID, nó, IP, usuário SSH, vCPU, RAM, disco e cota alocada atuais. Confirmar login SSH e Guest Agent na VM; conferir o tipo de CPU `host` no Proxmox por leitura.
2. Em **Recursos → Redimensionar**, aumentar primeiro apenas vCPU ou RAM dentro da cota disponível, mantendo o disco. Gerar a prévia, revisar o plano e aprovar. Confirmar tarefa concluída, dimensões na interface e no Proxmox, login SSH e cota atualizada. Em caso de falha, registrar o erro e verificar se a reserva permanece coerente antes de repetir.
3. Se o primeiro resize passar, aumentar o disco da mesma VM em 1 GiB dentro da cota, revisar o plano e aprovar. Confirmar tamanho provisionado no Proxmox e no Nightly; o crescimento da partição/sistema de arquivos dentro do Debian pode exigir uma etapa própria e não comprova, por si só, falha do provisionamento.
4. Testar desligar, ligar e reiniciar pela interface, conferindo tarefa e estado observado após cada ação. Verificar que o login SSH volta após a inicialização.
5. Por último, solicitar exclusão da VM descartável, revisar o plano e aprovar. Confirmar ausência do guest no Proxmox, recurso finalizado no Nightly, cota e VMID liberados, e eventos de auditoria. Se alguma etapa anterior falhar, interromper a sequência e preservar os IDs/erros para diagnóstico.

Nenhuma dessas ações foi executada pelo assistente. Não alterar diretamente o Proxmox durante o teste; usar somente as propostas e aprovações do Nightly.

## Verificações da retomada

- PostgreSQL local `nightly` confirmou as migrações `0003`, `0004` e `0005`. A API respondeu ao health check com o banco disponível. O worker Apalis iniciou em `nightly_test`. Nos dois testes de inicialização, o destino Proxmox foi apontado para loopback. No banco `nightly` havia zero tarefas OpenTofu em fila ou em execução sem revisão vinculada.
- `cargo test --locked --workspace` passou com PostgreSQL local, simulações da API Proxmox e validação do módulo LXC pelo OpenTofu. A regressão cobre a chegada tardia de um resultado, a rejeição de revisão antiga e a manutenção da revisão após a decisão.
- `cargo clippy --locked --workspace --all-targets`, `cargo fmt --all -- --check`, TypeScript após regeneração do contrato OpenAPI e `tofu fmt -check -recursive infra/tofu` passaram.
- A homologação de infraestrutura continua pendente de uma janela autorizada no Proxmox.

## Plano de retomada

### Fila, VMID e permissões por projeto — validação local

- A decisão humana e a tarefa de execução são gravadas na mesma transação. Se a publicação no Apalis falhar, a API aceita a decisão e o worker procura tarefas aprovadas em estado `queued` sem entrada correspondente na fila. A busca ocorre na inicialização e a cada cinco segundos. Em `nightly_test`, dois recuperadores concorrentes produziram uma única entrada com os IDs da tarefa e da aprovação originais.
- Antes de executar, o worker serializa as operações do Nightly por VMID e confere tarefa, aprovação, tenant, projeto, recurso, nó, tipo, workspace e alocação. Para criação, verifica a disponibilidade do VMID no cluster. Para operações em um recurso existente, faz um GET da configuração e exige a marca de identificação `Nightly managed (resource_id=...)`. O teste local cobriu VMID liberado, identificação divergente e nó incorreto usando PostgreSQL e um servidor HTTP simulado. A compatibilidade com recursos reais ainda depende de homologação.
- A migração `0007_project_memberships.sql` adiciona vínculos explícitos. O criador mantém acesso ao projeto. Para os demais usuários de projeto, o vínculo libera o escopo e o papel do tenant define as operações permitidas. Administradores de tenant e de plataforma podem administrar os projetos do tenant ativo. `PUT` e `DELETE /api/v1/projects/{project_id}/members/{user_id}` permitem conceder e revogar acesso com sessão, CSRF e auditoria. Projetos legados sem criador continuam administráveis pelos administradores do tenant.
- A suíte Rust passou no banco `nightly_test`. Pela API HTTP em loopback, um administrador de projeto recebeu 404 ao consultar projeto, tarefa e SSE de outro projeto e ao tentar rejeitar sua aprovação. A concessão permitiu a leitura e a revogação voltou a bloqueá-la. A API desse teste usou destino Proxmox em loopback e credenciais desativadas. Nenhuma operação foi enviada ao cluster real.
- Para reproduzir no PowerShell com o PostgreSQL local ativo, rode os comandos abaixo. A suíte inicia os simuladores necessários.

```powershell
$env:TEST_DATABASE_URL = 'postgres://nightly@127.0.0.1:5433/nightly_test?sslmode=disable'
cargo test --locked --workspace
```

| Ordem | Trabalho | Critério para avançar |
| --- | --- | --- |
| 1 — Aprovação e ambiente local | Concluído nesta retomada. Confirmar migrações e vincular a revisão à execução. | Um resultado atrasado e uma decisão sobre uma revisão substituída são rejeitados em teste. |
| 2 — Resize e consistência das operações | Implementado e testado localmente com PostgreSQL. Resize preserva rede, acesso e energia. | Concorrência validada entre projetos. A comparação do plano e do estado observado de um LXC real faz parte da homologação da etapa 4. |
| 3 — Fila, VMID, acesso por projeto e reconciliação | Recuperação de despacho, verificação do alvo, autorização por projeto e reconciliação de operações interrompidas (estado remoto Proxmox + OpenTofu antes de repetir ação ou liberar cota) implementadas e testadas localmente em `nightly_test` com simuladores. | Pronto para homologação da etapa 4 em janela autorizada no Proxmox real. |
| 4 — Homologação Proxmox da Entrega 2 | Usuário confirmou criação, resize e que a sequência posterior funcionou. Registrar nó, VMID, Cloud-Init, SSH, IPv4, Guest Agent, CPU `host`, dimensões antes/depois, ações efetivamente executadas, cota, estado remoto e auditoria. | Evidências registram nó, VMID do template e do clone, tarefas e estado final de cada operação, sem credenciais. |
| 5 — Entregas 3 e 4 | Cobrir ferramentas e provedores de IA com simulações e validar provedores reais quando disponíveis. Para deploy, implementar GitHub App e webhooks, receitas versionadas, execução isolada, Caddy, health check e rollback. | IA respeita autorização, cotas e aprovação. Um repositório permitido percorre o fluxo de deploy até uma aplicação saudável. |

## Como retomar

1. Leia este arquivo e `NITE_PaaS_IA_Requisitos_Tecnicos.md`.
2. No Windows, reinicie o stack local com `pwsh -NoProfile -ExecutionPolicy Bypass -File scripts/dev.ps1`.
3. Use um LXC e uma VM descartáveis, seguindo a aprovação humana do Nightly. Não use apply direto no Proxmox fora desse fluxo.
4. Após reiniciar, entre com o admin Microsoft atual e com uma segunda conta `@unijorge.com.br`. Na tela **Usuários**, atribua perfil, cota individual e acesso ao projeto; confirme que o usuário comum vê somente seus projetos/recursos e não consegue alterar cotas nem abrir a visão global do cluster. A IA permanece adiada até haver tokens reais; não executar simulações de provedor a pedido do usuário.

## Arquivos relevantes

- `crates/infrastructure/src/proxmox.rs` — cliente read-only Proxmox, `fetch_guest_ipv4` e cache `GuestIpCache` (TTL 10s).
- `crates/infrastructure/src/proxmox_lifecycle.rs` — inspeção remota (`inspect_guest`) e ações de ciclo de vida Proxmox.
- `crates/infrastructure/src/tofu.rs` — workspace, planos OpenTofu salvos por aprovação, `TF_VAR_root_unlock_password` somente no `plan`, `pull_state`, `import_existing` e `refresh_state`.
- `crates/infrastructure/src/db/resources.rs` — reservas de criação/resize, `fail_uncreated_resource_and_release`, `update_resource_ipv4`, `reconcile_resources_with_cluster` e liberação de cotas/VMID na exclusão.
- `crates/infrastructure/src/db/vmid.rs` — alocação/reutilização central de VMID considerando `vmid_allocations` e `resources` ativos.
- `crates/infrastructure/src/db/tasks.rs` — ledger de tarefas, `save_task_checkpoint` e exclusão de `execute_approved_action` do `recover_stale_tasks`.
- `crates/queue/src/lib.rs` — execução das operações aprovadas, `reconcile_interrupted_executions`, `poll_and_store_guest_ipv4`, `worker_id` único no Apalis e testes de reconciliação.
- `services/api/src/routes.rs` — listagens de recursos integradas a `reconcile_resources_with_cluster`.
- `infra/tofu/modules/lxc/` — módulo LXC e chave pública SSH.
- `infra/tofu/modules/vm/` — módulo VM e modelo de CPU.
- `apps/web/src/app/resources/page.tsx` — gerenciamento em destaque de VMs/LXCs criados, exibição de IPv4 real com cópia, botão/modal **Conectar** e modais nativos `<dialog>` com confirmação inline e instruções limpas pós-criação.
- `apps/web/src/app/audit/page.tsx` — página separada de Histórico de Ações com respostas técnicas recolhidas em `"Ver detalhes"`.
- `apps/web/src/app/approvals/page.tsx` — redirecionamento para `/resources`.
- `apps/web/src/components/app-shell.tsx` — navegação atualizada sem página separada de aprovações.
- `migrations/0003_reusable_released_vmids.sql`, `migrations/0004_require_saved_approval_plans.sql`, `migrations/0005_bind_approvals_to_plan_tasks.sql`, `migrations/0006_resize_reservations.sql` e `migrations/0007_project_memberships.sql` — reutilização de VMID, vínculo entre revisão e execução, reservas de resize e vínculos por projeto.

## Pós-MVP — MCP somente leitura (28/12/2026)

- Nova camada `nightly-operations` concentra consultas com RBAC e escopo de projeto, compartilhadas entre REST e agente nativo; o MCP usa essas consultas sem passar pelo provedor de IA. A consulta de cotas do agente agora respeita a cota individual de usuários comuns.
- O servidor /mcp oferece sete ferramentas de leitura por Streamable HTTP; não chama a fila, não aprova solicitações e não executa OpenTofu. A listagem REST mantém a reconciliação preexistente.
- A migração 0011 adiciona credenciais exclusivas do MCP com hash, expiração, rotação e revogação. A página IA Operacional mantém o chat nativo e permite gerar/copiar/revogar o token quando habilitado. Tokens são limitados aos projetos próprios/compartilhados e à cota individual, inclusive para administradores.
- MCP desabilitado por padrão; OAuth dos clientes, escopos granulares, acesso administrativo global e ferramentas de proposta ficam para etapas posteriores. O proxy reverso existente é Nginx; cenário e roteiro de publicação documentados em `docs/architecture/2026-12-28-nightly-mcp-readonly.md`.
- A compilação e os testes unitários de API, IA, domínio e política passaram. O teste integrado de credenciais foi compilado; a execução depende de PostgreSQL de testes, pois initdb foi bloqueado neste ambiente Windows (erro 87). Não foi acessado o Proxmox real nem alterada a produção.

## Pós-MVP - OAuth MCP com Entra ID (28/12/2026)

- Implementado servidor OAuth Nightly com descoberta, cliente ChatGPT pré-registrado, authorization code + PKCE S256 e login institucional Entra existente. Primeiro acesso provisiona usuário/vínculo/cota sem sessão web prévia; consentimento de leitura explícito.
- Migração 0012 armazena fluxos descartáveis, grants com tokens hash, refresh rotativo e detecção de replay; acesso MCP de 15 minutos, conexão renovável até 30 dias. Revogação individual em IA Operacional; token manual independente.
- Feature flag `NIGHTLY_MCP_OAUTH_ENABLED` desligada por padrão. Cliente registrado estaticamente, sem DCR/CIMD; sem ferramentas de mutação. Roteiro: `docs/architecture/2026-12-28-nightly-mcp-oauth.md`.
- Homologação real do Entra, ChatGPT, proxy e migração pendente. Nenhum serviço online foi alterado.
- Validação local: `cargo check --locked --offline --workspace`, 15 testes unitários (API, IA, domínio e política), exportação OpenAPI, geração dos tipos e `tsc --noEmit` concluídos; teste PostgreSQL de OAuth compilado, não executado por falta de banco local disponível.
