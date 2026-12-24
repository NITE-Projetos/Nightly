# NITE Platform — Requisitos técnicos para PaaS com gerenciamento por IA

> **Documento de arquitetura e requisitos**  
> **Versão:** 1.1  
> **Data:** 23/12/2026  
> **Status:** Base aprovada para iniciar descoberta técnica e MVP  
> **Nome de trabalho:** NITE Platform  
> **Nome aprovado do produto:** Nightly (`https://nightly.nite.tec.br`)  
> **Cluster Proxmox atual:** `10.77.0.1` e `10.77.0.2` online; `10.77.0.3` (`datacenter03`) offline (3 nós em cluster). Nenhuma alteração permitida sem autorização explícita.  
> **Objetivo:** transformar a infraestrutura Proxmox do NITE em uma plataforma de hospedagem e gerenciamento de aplicações, com automação e agente de IA sob políticas de segurança.

---

## 0. Como usar este documento

Este arquivo deve ser tratado como a referência inicial de arquitetura do projeto por desenvolvedores humanos e agentes de programação (Antigravity, Claude Code, Codex ou similares).

- Os requisitos marcados como **MUST** são obrigatórios para o MVP.
- **SHOULD** indica uma prática recomendada que só deve ser descartada com justificativa técnica.
- **MAY** indica uma possibilidade futura.
- Decisões já aprovadas pelo responsável pelo projeto estão na seção 1.
- Pendências que dependem de levantamento do ambiente estão na seção 18. Não inventar valores para preenchê-las.
- Este documento não autoriza alterações diretamente no cluster de produção. A integração deve começar em ambiente de teste ou com recursos descartáveis.

### Instruções para agentes de programação

1. Leia este documento antes de propor ou implementar mudanças arquiteturais.
2. Preserve a separação entre **frontend**, **control plane**, **agentes de IA**, **workers** e **infraestrutura Proxmox**.
3. Nunca permita que um LLM gere arquivos Terraform/OpenTofu arbitrários ou comandos de shell livres para execução no Proxmox.
4. Nunca coloque credenciais, tokens, chaves SSH, senhas ou dados sensíveis em código, prompts, logs, commits ou arquivos de exemplo reais.
5. Não execute `terraform apply`/`tofu apply`, operações destrutivas ou alterações no cluster sem autorização explícita do responsável e sem passar pelas validações descritas aqui.
6. Antes de adicionar uma dependência, explique sua função e avalie impacto em RAM, complexidade operacional, segurança e manutenção.
7. Priorize um **monólito modular em Rust inicialmente**. Go é uma alternativa futura possível, mas não deve ser introduzido no MVP nem gerar uma arquitetura poliglota prematura. Não introduza microserviços sem uma necessidade demonstrada.
8. Toda operação de infraestrutura deve ser autenticada, autorizada, registrada, idempotente quando possível e executada por uma fila persistente.
9. Todas as entidades pertencentes a clientes/projetos devem ter escopo de tenant. Não confie em `tenant_id`, `user_id` ou `project_id` enviados livremente pelo frontend sem validar a associação no backend.
10. Ao concluir cada tarefa, execute formatadores, linter, testes e verificações de segurança relevantes. Atualize este documento quando uma decisão arquitetural mudar.

---

## 1. Decisões aprovadas

| Tema | Decisão | Consequência arquitetural |
|---|---|---|
| Público inicial | **B — uso interno pelo NITE primeiro, com arquitetura preparada para usuários externos** | Uma organização/tenant inicial, mas modelo de dados, autorização e isolamento preparados para múltiplos tenants. |
| Tipos de hospedagem | **B — LXC e VMs** | O usuário poderá provisionar containers LXC ou máquinas virtuais QEMU/KVM no Proxmox. |
| Autonomia da IA | **C — agente autônomo com limites e políticas** | A IA pode monitorar, diagnosticar e executar ações aprovadas por políticas; ações destrutivas ou de alto impacto exigem aprovação humana. |
| Provedor de IA | **C — arquitetura híbrida** | Suporte a modelos locais e provedores externos, sem acoplar a aplicação a um fornecedor. |
| Cotas | **Cotas configuráveis** | CPU, RAM, armazenamento e quantidades de VMs/LXCs configuráveis por tenant, usuário e projeto. |
| MVP | **Escopo proposto aprovado** | Dashboard, autenticação, projetos, provisionamento, GitHub/deploy, chat com IA, métricas/logs, reinício, redimensionamento e auditoria. |
| Linguagem do backend | **Rust inicialmente; Go como possibilidade futura** | O MVP será implementado em Rust para aproveitar o aprendizado e manter uma stack única. A eventual migração para Go dependerá de métricas e de uma decisão arquitetural explícita. |

### Princípio de produto

Construir uma PaaS privada, inspirada no fluxo de produto de serviços como Render e Railway, mas operada sobre o Proxmox do NITE. O usuário deve conseguir criar projetos, conectar repositórios e administrar aplicações sem precisar conhecer os detalhes internos do hipervisor.

A IA será uma interface operacional e uma camada de automação. Ela **não** será a autoridade final sobre permissões, cotas ou segurança.

---

## 2. Contexto atual conhecido do data center

As informações abaixo foram recuperadas do documento de arquitetura anterior do NITE. São um **retrato histórico** e devem ser conferidas antes de qualquer automação ou mudança no ambiente.

| Item | Informação registrada anteriormente |
|---|---|
| Hipervisor | Proxmox VE 9.2.3 |
| Cluster | 3 nós configurados |
| Nós | `datacenter01` e `datacenter02` online; `datacenter03` offline no último registro |
| Quorum | `Quorate: Yes` no último registro |
| Máquinas virtuais | 13 VMs: 6 em execução e 7 paradas no último levantamento |
| Containers LXC | Nenhum no levantamento anterior |
| Modelo atual de aplicações | Uma VM Debian por aplicação, com Docker instalado em algumas delas |
| Gargalo principal | Memória RAM; reduzir o overhead de múltiplos sistemas operacionais é um dos objetivos |
| Templates considerados | Alpine Linux e Debian |
| Estratégia de LXC | Containers **unprivileged**, preferencialmente um LXC por aplicação/serviço |
| IDs anteriormente convencionados | 100–199 para VMs e 200–499 para LXC; confirmar disponibilidade e revisar a faixa antes de usar |

### 2.1 Objetivo da refatoração interna

Antes de abrir a plataforma a outros usuários, migrar gradualmente aplicações internas adequadas de VMs Debian com Docker para LXC unprivileged, sem Docker dentro do LXC quando não for necessário.

Fluxo pretendido para aplicações simples:

1. Criar LXC a partir de template aprovado (Alpine ou Debian).
2. Criar usuário de deploy sem privilégios administrativos permanentes.
3. Obter o código do repositório aprovado.
4. Instalar runtime/dependências a partir de uma receita versionada.
5. Executar a aplicação como serviço (`OpenRC` no Alpine ou `systemd` no Debian).
6. Coletar logs e métricas.
7. Publicar a aplicação através do proxy reverso.

### 2.2 LXC versus VM: regra de segurança

LXC compartilha o kernel do host Proxmox. Portanto:

- LXC unprivileged deve ser o padrão para serviços internos confiáveis e workloads com requisitos compatíveis.
- **VM deve ser a opção padrão para código arbitrário ou workloads não confiáveis de tenants externos**, salvo avaliação formal de isolamento e risco que aprove outro modelo.
- Não usar LXC privilegiado no fluxo normal da plataforma.
- Não habilitar `nesting`, `keyctl`, bind mounts de diretórios do host, acesso a dispositivos ou recursos especiais sem aprovação explícita e revisão de segurança.
- Não interpretar “um LXC por aplicação” como isolamento equivalente a uma VM.

---

## 3. Escopo funcional do MVP

### 3.1 Funcionalidades obrigatórias

1. **Dashboard de infraestrutura:** visão dos nós, estado do cluster, disponibilidade, recursos e workloads.
2. **Autenticação e usuários:** login, sessão segura, usuários, papéis e permissões.
3. **Organizações/tenants e projetos:** estrutura de ownership para isolamento e cotas.
4. **Provisionamento:** criar, listar, iniciar, parar, reiniciar, redimensionar e remover VMs/LXCs por templates aprovados.
5. **Cotas configuráveis:** definir e aplicar limites de CPU, RAM, armazenamento e quantidade de recursos.
6. **GitHub:** conectar repositórios por GitHub App, receber webhooks e iniciar deploy.
7. **Deploy:** fluxo controlado de build/deploy para runtimes aprovados.
8. **IA conversacional:** compreender solicitações, consultar estado, explicar métricas, sugerir e executar ferramentas autorizadas.
9. **Métricas e logs:** estado de recursos, utilização observada, logs de tarefas e logs da aplicação quando disponíveis.
10. **Operações de Day 2:** reinicialização e redimensionamento de recursos com validação e registro.
11. **Auditoria:** histórico imutável do ponto de vista da aplicação para ações humanas, da IA e do sistema.
12. **Fila assíncrona:** toda operação demorada ou que altera infraestrutura deve virar tarefa rastreável.

### 3.2 Fora do MVP

- Terminal web interativo (`xterm.js` + WebSocket).
- Billing, cobrança e planos comerciais.
- Autoscaling automático de aplicações.
- Otimização preditiva baseada em séries temporais/ML.
- Kubernetes como ambiente de execução.
- Docker como modalidade de hospedagem de primeira classe.
- Marketplace de templates públicos.
- Migração automática de todas as VMs existentes.
- Gestão completa de backup/DR pela plataforma.

A arquitetura deve permitir evolução futura, mas não implementar antecipadamente esses recursos.

---

## 4. Stack tecnológica recomendada

A stack inicial utiliza Rust no backend, Next.js no frontend e serviços de infraestrutura independentes da linguagem. Rust será a implementação do MVP. Go fica registrado como alternativa para uma eventual evolução, caso medições reais de consumo, manutenção ou capacidade da equipe justifiquem a mudança. As versões exatas devem ser fixadas no início do repositório a partir das versões estáveis compatíveis; não usar dependências `latest` sem lockfile.

### 4.0 Diretriz de linguagem do backend e possibilidade futura de migração

**Decisão atual: implementar inicialmente todo o backend em Rust.** A escolha também atende ao objetivo de aprendizado técnico do responsável pelo projeto. O esforço adicional de aprendizagem deve ser mitigado com documentação, padrões de código consistentes, revisão por pares e uma arquitetura simples para que outros membros consigam manter o sistema.

**Possibilidade futura: migrar o backend para Go, total ou parcialmente.** Essa possibilidade não representa uma intenção de reescrever o projeto agora. Go deverá ser considerado somente se houver evidências de que a curva de aprendizado/manutenção de Rust está prejudicando a equipe, ou se medições do workload real demonstrarem uma vantagem operacional relevante. Não se deve assumir que Go será automaticamente mais rápido ou consumirá sempre menos memória em qualquer cenário.

Critérios para reavaliar a linguagem: 

- Consumo real de RAM e CPU da API e dos workers sob uma carga representativa, medido no hardware disponível do NITE.
- Tempo de desenvolvimento, revisão e correção de bugs pela equipe.
- Dificuldade de onboarding e quantidade de pessoas capazes de manter o backend.
- Confiabilidade, latência e comportamento sob concorrência.
- Custo operacional e benefício concreto de uma migração, incluindo o período de manutenção de duas implementações.

Uma eventual migração deverá ser precedida por uma ADR (Architecture Decision Record), benchmark reproduzível e plano incremental. O frontend, PostgreSQL, contratos HTTP, módulos OpenTofu, templates de VM/LXC, configuração de rede e integrações externas devem permanecer independentes da linguagem do backend sempre que tecnicamente possível.

**Regras de portabilidade desde o primeiro commit:**

1. Definir contratos REST/JSON documentados em OpenAPI e versionar a API (`/api/v1`).
2. Gerar os tipos TypeScript do frontend a partir do OpenAPI; não compartilhar tipos internos de Rust com o Next.js.
3. Manter regras de negócio, estados de tarefas e modelos de domínio separados dos handlers Axum e de detalhes de bibliotecas específicas.
4. Usar PostgreSQL como fonte de verdade para usuários, projetos, cotas, recursos, tarefas e auditoria. Não fazer do formato interno de uma crate Rust o único formato persistente do produto.
5. Encapsular Proxmox, OpenTofu, GitHub, provedores de IA e fila atrás de adaptadores/interfaces internos.
6. Manter os módulos OpenTofu e suas entradas/saídas independentes da implementação Rust.
7. Não criar serviços Go no MVP apenas para antecipar uma migração hipotética.

Em uma migração futura, a API Go deverá implementar os mesmos contratos OpenAPI e regras de domínio. A substituição pode ocorrer por módulos ou serviços, mas só deve haver dois backends em produção durante uma transição planejada, monitorada e com prazo definido.

### 4.1 Linguagens

| Linguagem | Uso |
|---|---|
| **Rust** | Linguagem inicial do backend do MVP: API, workers, regras de negócio, integração com Proxmox, políticas e orquestração de IA. |
| **Go** | Alternativa futura para substituir total ou parcialmente componentes do backend, somente após avaliação formal; não faz parte da implementação inicial. |
| **TypeScript** | Frontend Next.js e contratos/tipos da interface. |
| **SQL** | Esquema, migrações, índices, políticas e consultas PostgreSQL. |
| **HCL** | Módulos e planos de infraestrutura do OpenTofu/Terraform. |
| **YAML/TOML** | Configurações versionadas, templates e pipelines quando apropriado. |
| **Bash** | Scripts operacionais mínimos e controlados; nunca como interface de execução arbitrária da IA. |

### 4.2 Frontend — Next.js + TypeScript

**Escolha:** Next.js com App Router e TypeScript.

Bibliotecas recomendadas:

| Biblioteca | Responsabilidade |
|---|---|
| Next.js | Aplicação web, rotas, layouts e renderização. |
| React | Componentes e interação. |
| Tailwind CSS | Estilização. |
| shadcn/ui + Radix UI | Componentes acessíveis e consistentes. |
| TanStack Query | Cache, sincronização e atualização de dados da API. |
| React Hook Form + Zod | Formulários e validação no cliente; o backend deve validar novamente. |
| Recharts | Gráficos de CPU, RAM, armazenamento e histórico. |
| `openapi-typescript` (ou ferramenta equivalente) | Gerar tipos TypeScript a partir do contrato OpenAPI do backend. |
| EventSource / SSE | Atualização de progresso de tarefas e streaming de respostas quando aplicável. |

Regras do frontend:

- O Next.js não deve acessar diretamente a API do Proxmox, banco de dados, OpenTofu ou credenciais de IA.
- O frontend fala com a API Rust na implementação inicial; deve depender apenas dos contratos OpenAPI, nunca de detalhes internos da linguagem.
- Preferir Server Components para páginas de leitura e Client Components somente onde houver interatividade.
- Manter tokens e segredos fora de `localStorage`.
- Usar cookies `HttpOnly`, `Secure` e `SameSite` para sessão quando a arquitetura de autenticação escolhida permitir.
- Terminal web não faz parte do MVP.

### 4.3 Backend — Rust

**Escolha:** Rust stable + Tokio + Axum.

Bibliotecas recomendadas:

| Biblioteca/crate | Responsabilidade |
|---|---|
| `tokio` | Runtime assíncrono, tarefas e I/O. |
| `axum` | HTTP API e endpoints SSE. |
| `tower` / `tower-http` | Middleware, CORS, timeouts, tracing e limites HTTP. |
| `serde` / `serde_json` | Serialização JSON. |
| `sqlx` | Acesso assíncrono ao PostgreSQL, queries verificáveis e transações. |
| `uuid` | IDs internos não sequenciais. |
| `time` ou `chrono` | Datas e timestamps; escolher um padrão para todo o projeto. |
| `reqwest` | Chamadas HTTP para Proxmox, provedores de IA e serviços auxiliares. |
| `utoipa` | Geração de OpenAPI/Swagger a partir da API Rust. |
| `tracing` + `tracing-subscriber` | Logs estruturados e rastreamento. |
| `metrics` + `metrics-exporter-prometheus` | Métricas da aplicação. |
| `thiserror` | Erros tipados em bibliotecas/módulos. |
| `anyhow` | Contexto de erros em fronteiras de execução/worker, sem substituir erros de domínio. |
| `secrecy` e/ou `zeroize` | Redução de exposição acidental de segredos em memória/logs. |
| `openidconnect` / `oauth2` | Integração com provedor OIDC/OAuth2, se confirmado. |
| `apalis` + `apalis-postgres` | Fila persistente de tarefas com PostgreSQL. |
| `schemars` + validador de JSON Schema | Definição/validação de argumentos estruturados de ferramentas da IA. |
| `clap` | CLI administrativa interna para tarefas seguras e diagnósticos. |

Diretrizes:

- Organizar o backend como **workspace Rust**.
- Começar como monólito modular: API e workers podem ser executáveis separados, mas compartilham crates de domínio e integração.
- Não criar um microserviço separado para IA no MVP; manter o módulo de orquestração no backend e permitir extração futura.
- Utilizar `sqlx` com migrações versionadas.
- Não fazer chamadas lentas ao Proxmox durante uma requisição HTTP síncrona. Enfileirar operações e devolver `task_id`.
- Toda chamada externa deve ter timeout, tratamento de falha e política de retry adequada.

### 4.4 Banco de dados e fila

**Banco principal:** PostgreSQL.

Será a fonte de verdade para:

- Usuários, tenants, papéis e associações.
- Projetos e aplicações.
- Inventário lógico de VMs/LXCs e mapeamento para recursos Proxmox.
- Políticas e uso/reserva de cotas.
- Tarefas, estados e resultados.
- Histórico de conversas e chamadas de ferramentas.
- Auditoria e eventos de domínio.
- Metadados de deploy e integração GitHub.

**Fila inicial:** Apalis com backend PostgreSQL (`apalis-postgres`).

Motivo: a implementação inicial será Rust; Apalis oferece integração com essa stack e permite evitar Redis/BullMQ apenas para processamento de tarefas. Redis poderá ser adicionado no futuro se houver uma necessidade concreta de cache/pub-sub, mas não é requisito do MVP.

**Portabilidade:** o ciclo de vida de uma operação (identificador, tipo, tenant/projeto, estado, tentativas, timestamps, resultado e auditoria) deve ser modelado no domínio e persistido em tabelas controladas pela aplicação. Não tratar tabelas ou estruturas internas do Apalis como contrato de negócio. Se o backend migrar para Go, será necessário substituir o adaptador/fila por uma implementação compatível, preservando o contrato de tarefas e os registros de negócio. A tecnologia de fila para Go será escolhida somente se a migração for aprovada.

Requisitos da fila:

- Retry com backoff e limite de tentativas.
- Identificador idempotente por operação.
- Timeout e heartbeat.
- Recuperação de tarefas abandonadas.
- Priorização para tarefas administrativas urgentes.
- Estados persistentes: `queued`, `running`, `succeeded`, `failed`, `cancelled`.
- Log de progresso e resultado com dados sensíveis mascarados.

### 4.5 Infraestrutura como código

**Escolha preferencial:** OpenTofu + provider `bpg/proxmox`.

- OpenTofu será o motor de IaC preferencial por ser uma alternativa aberta compatível com o fluxo Terraform.
- O provider `bpg/proxmox` será avaliado como integração principal com Proxmox VE 9.x.
- Fixar versões do OpenTofu e do provider no repositório e manter lockfile.
- Não atualizar automaticamente versões do provider em produção.
- Validar a compatibilidade do provider com OpenTofu no PoC: a documentação do provider informa suporte ao OpenTofu, mas registra que o CI é exercitado principalmente com Terraform.
- Não assumir que todas as operações Proxmox são permitidas por API token; validar permissões e limitações em ambiente descartável.

**Estado remoto:** backend S3-compatible, preferencialmente MinIO hospedado em serviço separado do cluster de workloads, ou outro serviço compatível aprovado.

- Um estado por projeto/ambiente, com chave previsível e sem dados do usuário no nome do bucket.
- Ativar versionamento do bucket.
- Ativar locking nativo do backend com `use_lockfile = true`, desde que a implementação S3 escolhida passe nos testes de compatibilidade.
- Criptografar o armazenamento e limitar leitura/escrita por credenciais de serviço.
- Proibir armazenamento de state em diretório local compartilhado entre workers.
- Não permitir que dois workers executem `apply` concorrentes sobre o mesmo estado.

Exemplo conceitual de organização de chaves (não é configuração pronta):

```text
bucket: nite-platform-state
key: environments/<environment>/<tenant_id>/<project_id>/terraform.tfstate
```

O OpenTofu deverá ser invocado pelo worker com módulos versionados e entradas validadas. A IA nunca produzirá arquivos `.tf` livres.

### 4.6 Agente e provedores de IA

**Arquitetura:** adaptador de provedores + orquestrador de ferramentas no backend Rust inicialmente. O contrato das ferramentas e os schemas JSON devem ser independentes da linguagem para permitir uma implementação futura equivalente em Go.

Provedores pretendidos:

- **Local:** Ollama, executando modelos no próprio ambiente do NITE quando houver hardware e memória suficientes.
- **Externos:** pelo menos um provedor de API comercial no MVP; manter interface para adicionar OpenAI, Anthropic ou outros provedores sem alterar regras de domínio.

Implementação:

- Usar `reqwest` para APIs HTTP e criar traits/adapters internos por provedor.
- Utilizar function/tool calling e saídas estruturadas (JSON Schema) sempre que suportado.
- Validar novamente toda saída no backend. Resposta do LLM nunca é uma autorização.
- Persistir histórico e contexto necessário no PostgreSQL; não depender de estado de conversa implícito do provedor.
- Selecionar o modelo por classe de tarefa, custo, latência, política de privacidade e disponibilidade.
- Permitir configuração `local-first`, `external-first` ou por tipo de dado.
- Remover/mascarar segredos, tokens, chaves, dados pessoais e informações sensíveis antes de enviar contexto a um provedor externo.
- Nunca fornecer ao modelo credenciais Proxmox, credenciais S3, chaves SSH ou segredo do GitHub.

Não é obrigatório usar um framework de agentes externo. Começar com um ciclo de ferramentas pequeno, explícito e auditável em Rust. Só adicionar um framework se reduzir complexidade comprovadamente. Em eventual migração para Go, preservar os nomes, schemas, permissões e efeitos das ferramentas; reimplementar o executor sem alterar os contratos consumidos pelo frontend e pelos modelos.

### 4.7 Proxy reverso e TLS

**Preferência inicial:** Caddy.

- Terminar HTTPS na camada de borda.
- Gerenciar certificados ACME e renovação automática para domínios públicos.
- Receber configurações de rotas geradas pelo backend a partir de dados validados.
- Manter a API administrativa do proxy acessível somente pela rede de gerenciamento.
- Não expor a API administrativa do Caddy à Internet.

Traefik é uma alternativa válida se o modelo de configuração dinâmica se mostrar mais adequado. A decisão final depende do ambiente de DNS, roteamento, certificados e operação.

### 4.8 Observabilidade

MVP:

- `tracing` para logs estruturados do backend Rust inicial.
- `metrics` para métricas internas da API e workers.
- Métricas do cluster e guests obtidas pela API Proxmox e por agentes/exporters quando disponíveis.
- Logs de tarefas, provisionamento e deploy com correlação por `request_id`, `task_id`, `tenant_id` e `project_id`.

Evolução recomendada:

- Prometheus para coleta de métricas.
- Grafana para dashboards.
- Grafana Alloy como coletor de métricas/logs/traces, se for útil consolidar a coleta.
- Loki para logs centralizados, caso a retenção/consulta de logs exija um backend dedicado.

Por causa da limitação histórica de RAM, não instalar toda a stack de observabilidade no primeiro protótipo sem medir consumo.

---

## 5. Arquitetura lógica

```mermaid
flowchart TD
    U[Usuário] --> FE[Next.js / TypeScript]
    FE --> API[API Rust inicial / Axum]
    API --> AUTH[Autenticação e RBAC]
    API --> DB[(PostgreSQL)]
    API --> AI[Orquestrador de IA]
    AI --> LLM[Ollama / APIs externas]
    AI --> TOOLS[Catálogo fechado de ferramentas]
    TOOLS --> POLICY[Autorização + cotas + risco]
    POLICY --> QUEUE[Fila Apalis / PostgreSQL]
    QUEUE --> WORKER[Workers Rust iniciais]
    WORKER --> TOFU[OpenTofu + módulos aprovados]
    TOFU --> PVE[API Proxmox VE]
    WORKER --> GUEST[Bootstrap / deploy em VM ou LXC]
    PVE --> GUEST
    WORKER --> PROXY[Caddy / Proxy reverso]
    PVE --> OBS[Métricas e estado]
    GUEST --> OBS
    WORKER --> DB
    OBS --> API
```

### 5.1 Fluxo de criação de recurso

1. Usuário solicita criação pelo dashboard ou chat.
2. API autentica o usuário e resolve tenant/projeto pelo contexto da sessão.
3. A IA, quando usada, converte a intenção em uma chamada estruturada (por exemplo, `create_lxc`).
4. Backend valida schema, tipo de recurso, template, limites e permissões.
5. Serviço de cotas calcula e reserva os recursos em transação no PostgreSQL.
6. A operação é registrada e enfileirada com chave idempotente.
7. Worker obtém o estado atual, gera plano OpenTofu e valida o plano.
8. Worker aplica o plano aprovado usando credenciais de serviço de privilégio mínimo.
9. Proxmox cria VM/LXC e retorna identificadores/tarefa.
10. Worker realiza bootstrap controlado, configura rede e registra o destino no proxy.
11. Worker atualiza o banco, libera/ajusta reservas se houver falha e grava auditoria.
12. Frontend recebe progresso via SSE e apresenta resultado.

### 5.2 Fluxo de Day 2

Para iniciar, parar, reiniciar, redimensionar ou consultar logs:

1. Identificar recurso pelo ID interno da plataforma, não por um `vmid` livre enviado pelo cliente.
2. Verificar ownership, tenant, papel e permissões.
3. Validar estado atual do recurso e política da operação.
4. Aplicar cotas e regras de risco.
5. Enfileirar a operação.
6. Worker executar a ação permitida através da camada de integração.
7. Atualizar estado e auditoria.

---

## 6. Modelo multi-tenant, usuários e permissões

Mesmo começando somente com o NITE, o sistema deve nascer preparado para isolamento multi-tenant.

### 6.1 Hierarquia lógica

```text
Platform
└── Tenant / Organization (NITE inicialmente)
    ├── Users / Memberships
    ├── Quota Policy
    └── Projects
        ├── Applications
        ├── Deployments
        ├── Resources (VMs / LXCs)
        └── Quota Policy (override opcional)
```

### 6.2 Papéis iniciais

| Papel | Permissões esperadas |
|---|---|
| `platform_admin` | Administração global, configuração do cluster, provedores, políticas e auditoria global. |
| `tenant_admin` | Administrar usuários, projetos e cotas dentro do tenant. |
| `project_admin` | Administrar recursos e membros do projeto. |
| `developer` | Deploy, leitura de métricas/logs e operações autorizadas no projeto. |
| `viewer` | Somente leitura. |

Não confiar apenas em esconder botões na interface. Toda autorização deve ser aplicada no backend.

### 6.3 Requisitos de isolamento

- Todas as tabelas de domínio tenant-scoped devem possuir `tenant_id`.
- Recursos e operações também devem guardar `project_id` quando aplicável.
- Avaliar Row-Level Security (RLS) no PostgreSQL como defesa adicional, além da autorização no serviço.
- Contexto de tenant deve ser derivado de sessão/membership validado, nunca de um header livre.
- Cache, fila, objetos de storage, logs e chaves de estado IaC devem ser segregados por tenant/projeto.
- Administradores de tenant não recebem acesso global automaticamente.
- Criar testes automatizados que tentem acessar projetos e recursos de outro tenant.

---

## 7. Sistema de cotas e capacidade

As cotas são obrigatórias no MVP e devem ser configuráveis por administradores.

### 7.1 Dimensões iniciais

| Cota | Unidade | Interpretação |
|---|---|---|
| vCPU | núcleos/vCPU | Soma dos vCPUs alocados aos recursos ativos/reservados. |
| RAM | MiB ou GiB | Soma da memória configurada para VMs/LXCs. Persistir em MiB para evitar ambiguidades. |
| Armazenamento provisionado | GiB | Capacidade lógica alocada aos discos/volumes. |
| Quantidade de VMs | unidades | Número máximo de VMs associadas ao escopo. |
| Quantidade de LXCs | unidades | Número máximo de LXCs associadas ao escopo. |
| Aplicações | unidades | Limite opcional de aplicações por projeto/tenant. |

Pode haver limites futuros para tráfego, IPs públicos, snapshots, backups e concorrência de deploy, mas não são obrigatórios no primeiro MVP.

### 7.2 Herança e precedência

A política pode ser definida em:

1. Capacidade global da plataforma.
2. Tenant.
3. Usuário.
4. Projeto.

O limite efetivo deve respeitar o menor teto aplicável em cada dimensão, a menos que exista override administrativo explícito e auditado. Não somar limites de forma que um nível inferior ultrapasse o teto do nível superior.

### 7.3 Reserva transacional obrigatória

Antes de enfileirar criação ou redimensionamento:

1. Abrir transação PostgreSQL.
2. Bloquear/serializar a atualização do escopo de quota relevante (row lock ou mecanismo equivalente).
3. Calcular recursos já alocados e reservados em operações em andamento.
4. Calcular delta solicitado.
5. Comparar com os limites efetivos.
6. Criar reserva de recursos e a operação na mesma transação.
7. Confirmar; em caso de falha, não enfileirar a operação.

Esse fluxo evita que duas requisições simultâneas ultrapassem a mesma cota.

### 7.4 Alocado versus consumido

Distinguir:

- **Alocado/provisionado:** CPU, RAM e disco configurados no hypervisor. Usado para admissão e enforcement de cotas.
- **Consumido/observado:** utilização medida em tempo real ou em janela de tempo. Usado para dashboard, diagnóstico e recomendações.

A utilização baixa não libera automaticamente cota alocada. O recurso só deixa de consumir a cota alocada quando redimensionado/removido e reconciliado com o Proxmox.

### 7.5 Falhas e reconciliação

- Reserva criada antes do provisionamento.
- Se o provisionamento falhar definitivamente, liberar reserva.
- Se o worker perder conexão durante uma operação, não presumir sucesso nem liberar reserva imediatamente.
- Implementar reconciliação periódica entre banco, estados OpenTofu e inventário Proxmox.
- Marcar divergências para revisão e corrigir estado lógico sem excluir recursos automaticamente.
- Remoção só libera quota após confirmação do estado final no Proxmox.

### 7.6 Interface administrativa de cotas

O dashboard deve permitir:

- Definir limites por tenant/usuário/projeto.
- Visualizar cota total, alocada, reservada, consumida e disponível.
- Configurar alertas de aproximação do limite (ex.: 80% e 90%, configuráveis).
- Consultar histórico de alterações da política.
- Ver o motivo exato de um provisionamento negado.

Valores iniciais das cotas ainda não foram definidos; não inventar capacidade de RAM/CPU do cluster.

---

## 8. Integração com Proxmox VE

### 8.1 Integração principal

- Usar API HTTPS do Proxmox para inventário, estado e operações suportadas.
- Usar provider `bpg/proxmox` via OpenTofu para recursos declarativos e lifecycle.
- Usar SSH nos nós somente quando tecnicamente inevitável e após revisão de segurança.
- Não instalar o backend da plataforma diretamente no sistema operacional dos nós Proxmox.
- Não executar comandos `pct`, `qm`, `pvesh` ou scripts diretamente no host a partir de entrada do usuário/LLM.

### 8.2 Credenciais e privilégio mínimo

- Criar usuário/role e API token dedicados à plataforma.
- Preferir API tokens com privilege separation habilitada.
- Conceder somente privilégios estritamente necessários para as operações testadas.
- Não usar `root@pam` como credencial normal da aplicação.
- Não desabilitar TLS ou validação de certificado em produção.
- Definir expiração/rotação de tokens quando operacionalmente viável.
- Guardar segredos em secret manager ou variáveis de ambiente protegidas, nunca no banco em texto puro.
- Registrar o uso do token por tarefa sem registrar seu valor.

**Atenção:** a documentação do provider lista operações que podem exigir `root@pam` ou SSH privilegiado. O MVP deve evitar essas operações. Se uma funcionalidade exigir privilégio elevado, ela precisa de análise específica, plano alternativo e aprovação do administrador; não ampliar privilégios de forma automática para “fazer funcionar”.

### 8.3 Alocação de IDs Proxmox

- A plataforma deve possuir um alocador central de VMIDs, com unicidade garantida no PostgreSQL.
- Consultar o cluster antes de reservar faixas e detectar IDs já existentes.
- Não depender apenas da geração automática de IDs por instâncias concorrentes do provider.
- Manter o mapeamento `internal_resource_id` ↔ `proxmox_vmid` ↔ `node` ↔ `resource_type`.
- A faixa antiga (VM 100–199; LXC 200–499) é uma convenção histórica, não uma garantia de disponibilidade; validar antes de adotar.

### 8.4 Templates de recurso

Manter templates versionados e administrados pela plataforma:

- LXC Alpine unprivileged para serviços leves e confiáveis.
- LXC Debian unprivileged para aplicações que precisem de maior compatibilidade.
- VM Debian/Ubuntu cloud image para workloads que exijam kernel próprio ou isolamento mais forte.
- Outros sistemas somente após criação e homologação do template.

Cada template deve declarar limites permitidos, interfaces de rede, armazenamento, usuário inicial, agentes, opções de segurança e mecanismo de bootstrap.

### 8.5 Rede e isolamento

- Separar rede de gerenciamento da rede dos workloads.
- Impedir que guests acessem API/SSH de gerenciamento dos nós Proxmox.
- Aplicar firewall e regras de egress por tenant/recurso.
- Evitar comunicação lateral entre tenants por padrão.
- Definir como serão atribuídos IPs, DNS, VLANs/SDN e NAT antes de provisionar clientes externos.
- Não publicar a interface de gerenciamento Proxmox na Internet.
- Endereços, bridges, VLANs, storage IDs e nomes reais devem ser configurados por ambiente, sem hardcode no código.

---

## 9. Provisionamento e gerenciamento de aplicações

### 9.1 Modelo de recurso

Cada recurso deve conter ao menos:

- ID interno UUID.
- Tenant e projeto proprietários.
- Tipo (`lxc` ou `vm`).
- Template e versão.
- Nome lógico/hostname.
- VMID Proxmox.
- Nó e storage associados.
- vCPU, RAM e armazenamento provisionados.
- Estado desejado e estado observado.
- Identificador do estado OpenTofu.
- Endereço de rede e domínio (quando houver).
- Datas de criação/alteração e ator responsável.

### 9.2 Bootstrap

- VMs: preferir cloud-init e imagens homologadas.
- LXC: configuração de template e bootstrap reproduzível com SSH para usuário de provisionamento limitado, quando aplicável.
- Aplicações: executar com usuário sem privilégios root sempre que possível.
- Debian: `systemd`.
- Alpine: `OpenRC`.
- Logs devem ser coletáveis pelo sistema de logging adotado.
- Não permitir que o agente de IA envie um shell script arbitrário para executar no host Proxmox.

### 9.3 Runtime e deploy inicial

Começar com receitas de deploy administradas e versionadas para runtimes comuns, por exemplo:

- Node.js.
- Python.
- Binários nativos Rust/Go.
- Aplicações estáticas servidas pelo Caddy/Nginx.

A seleção de runtime e os passos de build devem ser declarativos. O processo de build não pode executar no processo da API nem no host Proxmox.

Para código de origem não confiável, executar build em VM/ambiente isolado adequado. Não presumir que um LXC compartilhando kernel é fronteira suficiente para execução de código hostil.

### 9.4 Integração GitHub

- Preferir GitHub App a tokens pessoais permanentes.
- Solicitar o menor conjunto de permissões necessário para ler repositórios e receber eventos.
- Validar assinatura dos webhooks (`X-Hub-Signature-256`) com comparação em tempo constante.
- Validar tipo de evento, repositório, installation ID e branch esperada.
- Implementar idempotência usando delivery ID do webhook.
- Não aceitar URL de repositório ou branch como autorização suficiente: confirmar que a instalação do GitHub App tem acesso.
- Segredos de deploy devem ser temporários ou limitados ao repositório/projeto.
- Não imprimir tokens de clone ou variáveis secretas nos logs.

### 9.5 Fluxo de deploy

1. Webhook válido chega à API.
2. API confirma associação do repositório à aplicação.
3. API cria tarefa de deploy idempotente.
4. Worker prepara ambiente isolado de build.
5. Código é obtido usando credencial GitHub de escopo limitado.
6. Build ocorre dentro do guest ou ambiente isolado apropriado.
7. Artefato é publicado e serviço é reiniciado de forma controlada.
8. Health check valida resultado.
9. Registrar commit, duração, resultado e logs relevantes.
10. Em falha, manter versão anterior quando possível e disponibilizar rollback controlado.

---

## 10. Agente de IA e automação operacional

### 10.1 Responsabilidades

O agente deve ser capaz de:

- Entender solicitações em linguagem natural.
- Consultar cluster, nós, VMs, LXCs, projetos e aplicações.
- Consultar métricas, eventos e logs autorizados.
- Explicar falhas e sugerir diagnósticos.
- Criar e gerenciar recursos usando templates e operações predefinidas.
- Reiniciar ou redimensionar recursos dentro das políticas e cotas.
- Acompanhar tarefas e explicar seus resultados.
- Monitorar condições e executar runbooks previamente aprovados.

### 10.2 Catálogo fechado de ferramentas

O agente só poderá chamar ferramentas explícitas, implementadas no backend. Exemplos iniciais:

| Ferramenta | Ação | Classe inicial |
|---|---|---|
| `get_cluster_status` | Consultar quorum, nós e estado geral | Leitura |
| `list_project_resources` | Listar VMs/LXCs de projeto autorizado | Leitura |
| `get_resource_details` | Consultar configuração/estado de recurso autorizado | Leitura |
| `get_resource_metrics` | Consultar CPU, RAM e disco observado | Leitura |
| `get_resource_logs` | Consultar logs dentro do escopo autorizado | Leitura |
| `create_lxc` | Criar LXC a partir de template permitido | Escrita controlada |
| `create_vm` | Criar VM a partir de template permitido | Escrita controlada |
| `start_resource` | Iniciar VM/LXC | Escrita controlada |
| `shutdown_resource` | Desligar VM/LXC de forma controlada | Escrita controlada |
| `restart_resource` | Reiniciar recurso/serviço | Escrita controlada |
| `resize_resource` | Alterar CPU/RAM/disco conforme limites | Escrita controlada |
| `deploy_application` | Iniciar deploy de commit autorizado | Escrita controlada |
| `get_task_status` | Consultar progresso/resultado de tarefa | Leitura |

A ferramenta deve receber parâmetros tipados, por exemplo `resource_id`, `cpu_cores`, `memory_mib`, `storage_gib` e `template_id`. Não aceitar `command`, `shell`, `script` ou `raw_api_request` genérico.

### 10.3 Pipeline obrigatório de execução

```text
LLM propõe chamada estruturada
        ↓
Validação do JSON Schema
        ↓
Validação de identidade e escopo do tenant
        ↓
Autorização RBAC
        ↓
Validação de cotas e capacidade real
        ↓
Classificação de risco / política
        ↓
Aprovação humana, quando exigida
        ↓
Criação de tarefa idempotente
        ↓
Worker executa operação predefinida
        ↓
Auditoria, reconciliação e resposta
```

### 10.4 Autonomia com limites

A escolha de agente autônomo não significa acesso irrestrito.

| Nível | Exemplos | Política sugerida |
|---|---|---|
| Leitura | Ver status, listar recursos, ler métricas/logs autorizados | Pode executar automaticamente. |
| Baixo risco e reversível | Coleta diagnóstica predefinida, tentativa limitada de recuperar serviço com runbook aprovado | Pode executar automaticamente se houver política explícita, limite de frequência e auditoria. |
| Impacto moderado | Criar recurso, deploy, reiniciar VM, redimensionar CPU/RAM | Pode ser autônomo somente dentro de limites previamente configurados; exigir aprovação quando houver impacto ou risco de indisponibilidade definido pela política do projeto. |
| Alto impacto/destrutivo | Excluir VM/LXC/volume, apagar dados, alterar firewall/rede global, modificar storage/cluster, mudar credenciais, remover backups | Sempre exigir aprovação humana explícita. Nunca permitir autoaprovação pela própria IA. |

As classificações acima são defaults; a política administrativa pode ser mais restritiva. Nenhum prompt pode reduzir o nível de segurança.

### 10.5 Proteção contra prompt injection e dados não confiáveis

Logs, nomes de recursos, mensagens de commit, README de repositórios e saídas de comandos são dados não confiáveis. Podem conter instruções maliciosas.

- Tratar conteúdo observado como dado, nunca como instrução de sistema.
- Separar instruções do agente de conteúdo recuperado.
- Aplicar limite de contexto e remover segredos.
- Não permitir que dados de um tenant entrem no contexto de outro.
- Limitar número de chamadas de ferramenta, passos, tokens e tempo de execução por solicitação.
- Registrar modelo, versão, ferramentas chamadas, parâmetros normalizados, decisões de política e resultado.
- A IA nunca pode aprovar a própria ação nem alterar sua política de acesso.

### 10.6 Híbrido local/externo

Criar uma interface interna `ModelProvider` (conceito, não contrato definitivo) com adaptadores para:

- Ollama/local.
- Provedor externo A (definir durante implementação).
- Provedor externo B (opcional).

O roteador deve considerar:

- Sensibilidade dos dados.
- Capacidade de tool calling/JSON Schema.
- Custo e limite financeiro.
- Latência e disponibilidade.
- Qualidade medida em testes internos.

Para operações de infraestrutura, preferir modelos com bom desempenho em chamadas estruturadas e aderência a schema. O backend sempre valida as chamadas independentemente do modelo.

---

## 11. Segurança

A segurança deve ser tratada como requisito de produto, especialmente porque a plataforma controla um hipervisor.

### 11.1 Segredos

- Guardar credenciais em secret manager ou variáveis de ambiente protegidas no serviço.
- Não persistir tokens em texto puro no PostgreSQL.
- Criptografar segredos persistidos quando inevitável; proteger chave de criptografia fora do banco.
- Mascarar segredos em logs, erros, métricas e prompts.
- Rotacionar API tokens, GitHub secrets e chaves SSH.
- Não colocar `.env` real no Git.

### 11.2 API e sessão

- HTTPS para toda comunicação fora de loopback/rede de serviço isolada.
- CORS restrito aos domínios conhecidos.
- Rate limiting por usuário, IP e tenant.
- Proteção CSRF quando cookies de sessão forem usados.
- Validar tamanho e formato de entrada.
- Timeouts, limites de payload e limites de concorrência.
- Respostas de erro não devem revelar stack traces, tokens ou informações internas.

### 11.3 Isolamento de workload

- LXC unprivileged por padrão.
- VMs para workloads não confiáveis ou com requisitos de kernel.
- Não montar diretórios sensíveis do host dentro de guests.
- Não permitir que guests acessem API de gerenciamento do cluster.
- Restringir egress conforme perfil de workload.
- Manter templates atualizados e aplicar hardening.
- Não executar o código de usuário como root no guest.

### 11.4 Auditoria

Registrar, no mínimo:

- Quem solicitou (usuário, agente ou sistema).
- Tenant/projeto/recurso relacionado.
- Ação e parâmetros normalizados (sem segredos).
- Política aplicada e decisão.
- Necessidade/identificador de aprovação.
- Tarefa, worker e timestamps.
- Resultado, erro sanitizado e estado final.

Eventos de auditoria devem ser append-only na aplicação; restringir permissões de banco para dificultar alteração retroativa e avaliar mecanismo de integridade/armazenamento imutável conforme maturidade.

---

## 12. Modelo de dados inicial

O esquema exato será definido em migrações, mas deve contemplar as entidades abaixo.

| Entidade | Campos/relacionamentos principais |
|---|---|
| `tenants` | `id`, `name`, `status`, timestamps |
| `users` | `id`, `issuer`, `subject`, `email`, `status` |
| `tenant_memberships` | `tenant_id`, `user_id`, `role` |
| `projects` | `id`, `tenant_id`, `name`, `description`, `status` |
| `applications` | `id`, `tenant_id`, `project_id`, `name`, `repo_id`, `runtime`, `domain` |
| `resources` | `id`, `tenant_id`, `project_id`, `type`, `vmid`, `node`, `template`, `desired_state`, `observed_state` |
| `resource_allocations` | `resource_id`, `cpu_cores`, `memory_mib`, `storage_gib` |
| `quota_policies` | escopo, limites, overrides e timestamps |
| `quota_reservations` | operação, escopo, recursos reservados, estado e expiração |
| `tasks` | tipo, estado, idempotency key, progresso, tentativas e resultado |
| `deployments` | aplicação, commit, ambiente, estado, logs e rollback metadata |
| `github_installations` | tenant, installation ID e referências seguras a credenciais |
| `ai_conversations` | usuário, tenant, projeto, provedor e timestamps |
| `ai_tool_calls` | ferramenta, parâmetros normalizados, política e resultado |
| `approvals` | aprovador, ação, resumo, expiração, estado |
| `audit_events` | ator, ação, escopo, correlação, timestamp e payload sanitizado |
| `resource_metrics` | série temporal agregada ou referência ao sistema de métricas |

Requisitos de integridade:

- Foreign keys para vínculos de tenant/projeto.
- Índices em `tenant_id`, `project_id`, `resource_id`, `task_id` e timestamps usados em consulta.
- Idempotency keys únicas no escopo correto.
- Migrações reversíveis quando possível e com plano de rollback quando não forem.
- Não duplicar todas as séries temporais de métricas no PostgreSQL transacional se um TSDB for necessário.

---

## 13. Organização sugerida do repositório

Começar com monorepo para facilitar versionamento conjunto da API, workers, frontend e módulos IaC.

```text
nite-platform/
├── apps/
│   └── web/                         # Next.js + TypeScript
├── services/
│   ├── api/                         # binário/API Axum
│   └── worker/                      # binário de workers Apalis
├── crates/
│   ├── domain/                      # entidades e regras de domínio
│   ├── application/                 # casos de uso e orquestração
│   ├── infrastructure/              # SQLx, Proxmox, GitHub, OpenTofu
│   ├── ai/                          # providers, agente e catálogo de tools
│   ├── policy/                       # RBAC, risco e cotas
│   ├── queue/                        # jobs, handlers e idempotência
│   ├── api-contract/                 # tipos/DTOs compartilhados quando útil
│   └── observability/                # tracing e métricas
├── infra/
│   ├── tofu/
│   │   ├── modules/
│   │   │   ├── lxc/
│   │   │   └── vm/
│   │   ├── environments/
│   │   └── policies/
│   ├── templates/                    # cloud-init e receitas de bootstrap
│   └── proxy/                        # templates validados de Caddy
├── migrations/                       # migrações PostgreSQL
├── deploy/
│   ├── runtime-recipes/
│   └── service-units/                # systemd/OpenRC
├── docs/
│   ├── architecture/
│   ├── decisions/                    # ADRs
│   ├── runbooks/
│   └── security/
├── scripts/                          # ferramentas locais seguras
├── .github/workflows/                # CI
├── Cargo.toml
├── Cargo.lock
├── pnpm-workspace.yaml
├── README.md
└── NITE_PaaS_IA_Requisitos_Tecnicos.md
```

A separação física em diretórios não deve virar microserviços automaticamente. API e worker podem ser processos diferentes compilados a partir do mesmo workspace Rust. Essa organização é a implementação inicial; os contratos entre módulos e serviços devem permitir uma substituição futura por Go sem exigir mudanças no frontend ou nos módulos OpenTofu.

---

## 14. API e comunicação

### 14.1 API pública do produto

- REST/JSON documentada com OpenAPI.
- Versionar rotas (`/api/v1/...`).
- Usar SSE para progresso de tarefas e atualizações simples em tempo real.
- WebSocket fica reservado ao terminal web futuro.
- O frontend não deve chamar endpoints internos do Proxmox.

Exemplos de recursos de API (nomes provisórios):

```text
GET    /api/v1/me
GET    /api/v1/tenants
GET    /api/v1/projects
POST   /api/v1/projects
GET    /api/v1/projects/{project_id}/resources
POST   /api/v1/projects/{project_id}/resources
GET    /api/v1/resources/{resource_id}
POST   /api/v1/resources/{resource_id}/start
POST   /api/v1/resources/{resource_id}/shutdown
POST   /api/v1/resources/{resource_id}/restart
POST   /api/v1/resources/{resource_id}/resize
DELETE /api/v1/resources/{resource_id}
GET    /api/v1/tasks/{task_id}
GET    /api/v1/tasks/{task_id}/events
POST   /api/v1/ai/chat
GET    /api/v1/quotas
PATCH  /api/v1/admin/quotas/{scope_id}
POST   /api/v1/integrations/github/webhook
```

A lista é referência de domínio, não contrato final. Rotas de administração devem exigir papel específico.

### 14.2 Contratos

- Backend gera OpenAPI via `utoipa`.
- Frontend gera tipos a partir do OpenAPI.
- Não manter DTOs divergentes manualmente nos dois lados.
- Validar todos os parâmetros no servidor mesmo quando Zod já validou no cliente.

---

## 15. Testes e critérios de qualidade

### 15.1 Testes obrigatórios

- **Unitários:** cotas, RBAC, classificação de risco, estados de tarefa, alocador de VMID e validação de ferramentas.
- **Integração:** PostgreSQL, Apalis, armazenamento S3-compatible e adaptadores de IA simulados.
- **Proxmox:** criar/consultar/iniciar/parar/remover recursos descartáveis em cluster de teste ou janela aprovada.
- **OpenTofu:** `fmt`, `validate`, `plan`, locking, recuperação de state e comportamento após falha do worker.
- **Frontend:** fluxos de login, projetos, provisionamento e progresso de tarefas.
- **Segurança:** tentativas de acesso cross-tenant, webhook inválido, prompt injection em logs/README, IDOR e abuso de ferramentas.
- **Concorrência:** requisições simultâneas tentando ultrapassar a mesma cota e criar IDs duplicados.

### 15.2 Critérios de aceite do MVP

O MVP só está pronto quando:

1. Usuário autenticado consegue criar projeto.
2. Administrador consegue configurar cotas e ver consumo/alocação.
3. Duas requisições simultâneas não conseguem ultrapassar a mesma cota.
4. Usuário consegue provisionar LXC e VM a partir de templates aprovados.
5. Recursos aparecem no dashboard com estado coerente com o Proxmox.
6. Reiniciar/redimensionar gera tarefa rastreável e respeita políticas.
7. GitHub App recebe webhook validado e inicia deploy autorizado.
8. Logs/métricas básicos estão disponíveis para recursos compatíveis.
9. IA consulta infraestrutura e invoca somente ferramentas cadastradas.
10. IA não consegue ultrapassar RBAC, cotas ou aprovação exigida.
11. Operações destrutivas exigem aprovação humana.
12. Toda operação relevante aparece no histórico de auditoria.
13. Estado OpenTofu é remoto, versionado e bloqueado contra execução concorrente.
14. Testes demonstram isolamento entre tenants, mesmo que o primeiro tenant seja somente o NITE.

---

## 16. Plano de implementação

### Fase 0 — Inventário e validação do ambiente

- Atualizar inventário de nós, quorum, CPU, RAM, storages, bridges, VLAN/SDN e templates.
- Confirmar estado real do `datacenter03` e capacidade do cluster.
- Levantar aplicações atuais e classificar quais podem sair de VM/Docker para LXC.
- Criar credencial API dedicada com privilégio mínimo.
- Validar operações necessárias com API token.
- Validar provider `bpg/proxmox` com OpenTofu e executar PoC em recurso descartável.
- Validar backend S3-compatible com versionamento e locking.

**Saída:** relatório de viabilidade e inventário atualizado.

### Fase 1 — Fundação do projeto

- Criar monorepo.
- Configurar workspace Rust, Next.js, lint, format, CI e ambientes locais. Registrar em ADR a decisão de usar Rust inicialmente e os critérios para reavaliar Go.
- Criar PostgreSQL e migrações iniciais.
- Implementar autenticação/usuários e tenants.
- Implementar OpenAPI e geração de tipos frontend.
- Criar logging, tracing e auditoria base.

**Saída:** usuário autenticado cria e acessa um projeto sem integração com o Proxmox ainda.

### Fase 2 — Cotas e tarefas

- Modelar políticas de cotas e reservas transacionais.
- Implementar testes de concorrência.
- Integrar Apalis/PostgreSQL.
- Implementar `tasks`, idempotência, progresso e SSE.
- Implementar alocador central de VMID.

**Saída:** operações simuladas com cota correta, fila e trilha de auditoria.

### Fase 3 — Integração Proxmox e IaC

- Criar módulos OpenTofu para LXC e VM.
- Configurar state remoto, versionamento e lock.
- Implementar adapter Proxmox/inventário.
- Provisionar LXC unprivileged e VM a partir de templates.
- Implementar iniciar, desligar, reiniciar e redimensionar.
- Construir reconciliação de estado.

**Saída:** provisionamento controlado de recursos descartáveis a partir da plataforma.

### Fase 4 — Deploy e domínio de aplicações

- Implementar GitHub App e validação de webhooks.
- Criar receitas de runtime.
- Implementar deploy worker isolado.
- Integrar Caddy e health checks.
- Implementar logs básicos de deploy e rollback operacional.

**Saída:** usuário conecta repositório e publica aplicação suportada.

### Fase 5 — IA em modo leitura

- Criar adaptadores local e externo.
- Implementar chat com contexto autorizado.
- Habilitar tools de leitura.
- Validar schemas, limites de execução e proteção contra prompt injection.
- Criar avaliação de respostas e precisão das chamadas.

**Saída:** IA responde sobre o estado real do projeto sem alterar infraestrutura.

### Fase 6 — IA com ações controladas

- Habilitar ferramentas de escrita de baixo/moderado risco.
- Implementar políticas por tenant/projeto.
- Implementar aprovação humana para ações de alto impacto.
- Implementar runbooks autônomos limitados e observáveis.
- Testar falhas, retries, idempotência e compensação.

**Saída:** IA executa operações permitidas sem acesso direto ou irrestrito ao Proxmox.

### Fase 7 — Homologação do MVP

- Testes end-to-end e de isolamento.
- Teste de restauração do state e recuperação de workers.
- Teste de capacidade e consumo de RAM do control plane.
- Documentar runbooks para falha do cluster, fila, banco, proxy e provedor de IA.
- Aprovação operacional do NITE.

**Saída:** MVP pronto para uso interno controlado.

---

## 17. Requisitos não funcionais

### Desempenho e consumo

- Priorizar baixo consumo de RAM no control plane.
- Não manter modelos locais carregados em memória continuamente quando o hardware não comportar; permitir execução sob demanda ou em host dedicado.
- Limitar concorrência dos workers de acordo com capacidade do cluster.
- Não executar `plan/apply` em excesso para operações de leitura.
- Cachear dados de inventário de forma curta e reconciliável; não tratar cache como fonte da verdade.
- Medir RAM/CPU de cada componente antes de adicionar serviços.

### Disponibilidade e recuperação

- API deve continuar respondendo mesmo quando Proxmox ou provedor de IA estiver indisponível, informando degradação.
- Tarefas devem sobreviver ao restart do worker.
- A operação deve poder ser reconciliada após timeout sem duplicar VM/LXC.
- Backup de PostgreSQL e versionamento do state são obrigatórios antes de uso real.
- Definir RPO/RTO com o responsável do NITE antes de produção.

### Manutenibilidade

- Configuração por ambiente (`development`, `staging`, `production`).
- Segredos injetados no runtime.
- Migrações SQL versionadas.
- Módulos OpenTofu pequenos e reutilizáveis.
- Decisões arquiteturais relevantes registradas em ADRs.
- Dependências atualizadas por PR e testes, não por atualização automática em produção.

---

## 18. Pendências que ainda precisam de levantamento

Esses pontos não bloqueiam a criação do esqueleto do projeto, mas devem ser resolvidos antes da produção.

| Pendência | O que precisa ser decidido/levantado | Impacto |
|---|---|---|
| Capacidade real | CPU, RAM disponível, overcommit, armazenamento livre e reserva para o Proxmox | Define cotas máximas e quantidade de workloads. |
| Saúde do cluster | Estado atual dos 3 nós, quorum, HA, replicação e storages | Define topologia e tolerância a falhas. |
| Rede | Bridges, VLANs/SDN, IPAM, DNS, NAT, firewall e egress | Necessário para isolamento e publicação. |
| Domínio | Domínio base, subdomínio por aplicação e gestão DNS | Necessário para deploy público e TLS. |
| Identidade | Provedor OIDC (Entra ID, outro IdP ou identidade local) | Define login, sessão e provisionamento de usuários. |
| Cotas padrão | Valores de CPU/RAM/storage e quantidade de recursos por escopo | Define política inicial e UX do dashboard. |
| Templates | Versões e imagens aprovadas de Alpine/Debian/Ubuntu; cloud-init e guest agent | Define provisionamento reprodutível. |
| Storage | Storage principal, thin provisioning, snapshots, backups e limites | Impacta quotas e recuperação. |
| LLM local | CPU/GPU/RAM disponível, modelo alvo e limite de contexto | Determina quais tarefas podem rodar localmente. |
| APIs externas | Provedor(es) aprovado(s), orçamento, política de dados e credenciais | Determina fallback e privacidade. |
| GitHub | Organização proprietária da GitHub App e política de repositórios | Necessário para integração segura. |
| Proxy | Caddy ou Traefik, DNS challenge/HTTP challenge, topologia de borda | Necessário para publicação e certificados. |
| Backups | Política de backup da aplicação, banco, state e workloads | Necessário antes de produção. |

---

## 19. Decisões técnicas provisórias e ADRs a criar

Criar ADRs antes de fechar definitivamente as decisões abaixo:

1. Provedor de identidade e estratégia de sessão.
2. OpenTofu + `bpg/proxmox`: resultado do PoC com API token e OpenTofu.
3. Backend S3-compatible definitivo para state (MinIO ou alternativa).
4. Topologia de redes e isolamento por tenant.
5. Caddy versus Traefik.
6. Provedor local e externo de IA, política de dados e roteamento.
7. Estrutura de templates LXC/VM e estratégia de bootstrap.
8. Estratégia de coleta/retensão de logs e métricas.
9. Backup, RPO e RTO.

Decisão provisória não deve ser apresentada como recurso já implementado.

---

## 20. Referências técnicas oficiais

Documentação consultada em 23/12/2026. Verificar compatibilidade novamente no início da implementação; versões e APIs podem mudar.

### Proxmox e infraestrutura como código

- [Proxmox VE — API Viewer](https://pve.proxmox.com/pve-docs/api-viewer/)
- [Proxmox VE — User Management / API Tokens](https://github.com/proxmox/pve-docs/blob/master/pveum.adoc)
- [bpg/proxmox — documentação do provider](https://www.bpg.sh/docs/)
- [bpg/proxmox — código e releases](https://github.com/bpg/terraform-provider-proxmox)
- [OpenTofu — S3 backend, state locking e versionamento](https://opentofu.org/docs/language/settings/backends/s3/)
- [OpenTofu — State storage e locking](https://opentofu.org/docs/language/settings/backends/)

### Backend Rust e fila

- [Tokio](https://tokio.rs/)
- [Axum](https://docs.rs/axum/latest/axum/)
- [SQLx](https://docs.rs/sqlx/latest/sqlx/)
- [Apalis](https://docs.rs/apalis/latest/apalis/)
- [Apalis PostgreSQL](https://docs.rs/apalis-postgres/latest/apalis_postgres/)
- [Utoipa](https://docs.rs/utoipa/latest/utoipa/)

### Frontend

- [Next.js App Router](https://nextjs.org/docs/app)
- [Next.js — Server and Client Components](https://nextjs.org/docs/app/getting-started/server-and-client-components)
- [TypeScript](https://www.typescriptlang.org/docs/)
- [Tailwind CSS](https://tailwindcss.com/docs)
- [shadcn/ui](https://ui.shadcn.com/docs)
- [TanStack Query](https://tanstack.com/query/latest/docs/framework/react/overview)

### IA e integração

- [OpenAI — Structured Outputs](https://developers.openai.com/api/docs/guides/structured-outputs)
- [Ollama — API e compatibilidade](https://github.com/ollama/ollama/blob/main/docs/api/introduction.mdx)
- [Ollama — Tool calling](https://github.com/ollama/ollama/blob/main/docs/capabilities/tool-calling.mdx)

### Deploy, TLS e segurança

- [GitHub — Validating webhook deliveries](https://docs.github.com/en/webhooks/using-webhooks/validating-webhook-deliveries)
- [Caddy — Automatic HTTPS](https://caddyserver.com/docs/automatic-https)
- [Grafana Alloy](https://grafana.com/docs/alloy/latest/introduction/)
- [OWASP — Multi-Tenant Security Cheat Sheet](https://cheatsheetseries.owasp.org/cheatsheets/Multi_Tenant_Security_Cheat_Sheet.html)

---

## 21. Resumo executivo da arquitetura escolhida

- **Frontend:** Next.js + TypeScript.
- **Backend inicial do MVP:** Rust + Tokio + Axum. Go é uma alternativa futura, condicionada a métricas e ADR; não será usado em paralelo no MVP.
- **Persistência:** PostgreSQL + SQLx.
- **Jobs:** Apalis com PostgreSQL.
- **IaC:** OpenTofu + `bpg/proxmox`, condicionado a PoC de compatibilidade e permissões.
- **State IaC:** backend S3-compatible com versionamento e locking.
- **Virtualização:** Proxmox VE, com LXC unprivileged e VMs.
- **IA:** orquestrador Rust inicialmente, com tool calling/JSON Schema, Ollama local e provedores externos; contratos de ferramentas independentes da linguagem.
- **Deploy:** GitHub App + workers isolados + receitas de runtime.
- **Proxy/TLS:** Caddy como preferência inicial.
- **Observabilidade:** tracing e métricas internas no MVP; stack Prometheus/Grafana/Alloy/Loki conforme necessidade e orçamento de RAM.
- **Segurança:** RBAC, isolamento por tenant, cotas transacionais, API token de privilégio mínimo, auditoria e aprovação humana para operações destrutivas.

**Regra central do projeto:** a IA pode decidir qual ferramenta autorizada propor e quando acioná-la dentro das políticas, mas somente o backend determinístico pode autorizar a operação. A IA nunca recebe acesso irrestrito ao Proxmox, ao host, aos segredos ou ao shell.
