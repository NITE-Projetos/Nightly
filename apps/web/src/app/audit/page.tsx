"use client";

import { useQuery } from "@tanstack/react-query";
import { useMemo } from "react";
import { AppShell } from "@/components/app-shell";
import { api, type ApprovalDto, type TaskDto } from "@/lib/api-client";

const ACTION_LABELS: Record<string, string> = {
  create_lxc: "Criar LXC",
  create_vm: "Criar VM",
  resize_resource: "Redimensionar",
  start_resource: "Iniciar",
  shutdown_resource: "Desligar",
  restart_resource: "Reiniciar",
  delete_resource: "Excluir",
};

const APPROVAL_STATUS_META: Record<string, { label: string; className: string }> = {
  approved: {
    label: "Confirmada",
    className: "bg-[var(--nite-status-done)]/15 text-[var(--nite-status-done)]",
  },
  rejected: {
    label: "Cancelada",
    className: "bg-white/10 text-[var(--nite-text-secondary)]",
  },
  expired: {
    label: "Expirada",
    className: "bg-[var(--nite-status-warning)]/15 text-[var(--nite-status-warning)]",
  },
  pending: {
    label: "Pendente",
    className: "bg-[var(--nite-status-warning)]/15 text-[var(--nite-status-warning)]",
  },
};

function taskBadgeClass(status: string): string {
  if (status === "succeeded") {
    return "bg-[var(--nite-status-done)]/15 text-[var(--nite-status-done)]";
  }
  if (status === "failed") {
    return "bg-[var(--nite-status-error)]/15 text-[var(--nite-status-error)]";
  }
  return "bg-[var(--nite-status-progress)]/15 text-[var(--nite-status-progress)]";
}

function findLinkedTask(approval: ApprovalDto, tasks: TaskDto[]): TaskDto | undefined {
  const execKey = `approval-exec-${approval.id}`;
  return (
    tasks.find((t) => t.idempotency_key === execKey) ??
    (approval.plan_task_id ? tasks.find((t) => t.id === approval.plan_task_id) : undefined)
  );
}

export default function AuditPage() {
  const approvalsQuery = useQuery({
    queryKey: ["approvals"],
    queryFn: api.listApprovals,
    refetchInterval: 8_000,
  });

  const tasksQuery = useQuery({
    queryKey: ["tasks"],
    queryFn: api.listTasks,
    refetchInterval: 5_000,
  });

  const auditQuery = useQuery({
    queryKey: ["audit"],
    queryFn: api.listAudit,
    refetchInterval: 5_000,
  });

  const tasks = tasksQuery.data ?? [];
  const operations = useMemo(
    () =>
      (approvalsQuery.data ?? []).map((approval) => ({
        approval,
        task: findLinkedTask(approval, tasks),
      })),
    [approvalsQuery.data, tasks],
  );

  return (
    <AppShell>
      <div className="mb-6">
        <p className="font-mono text-xs uppercase tracking-widest text-[var(--nite-brand-accent)]">
          Rastreabilidade & Fila Apalis
        </p>
        <h1 className="nite-metal-text font-heading text-3xl font-bold">Histórico de Ações</h1>
        <p className="mt-1 text-sm text-[var(--nite-text-secondary)]">
          Registro separado de operações, respostas técnicas e auditoria.
        </p>
      </div>

      <section className="nite-card mb-6 overflow-hidden">
        <div className="flex items-center justify-between border-b border-[var(--nite-border-subtle)] px-5 py-3.5">
          <h2 className="font-heading text-sm font-semibold">Histórico de Operações</h2>
          <span className="font-mono text-xs text-[var(--nite-text-muted)]">
            {operations.length} registro(s)
          </span>
        </div>
        <div className="overflow-x-auto">
          <table className="w-full text-left text-xs">
            <thead className="border-b border-[var(--nite-border-subtle)] bg-white/[0.02] text-[var(--nite-text-muted)]">
              <tr>
                <th className="px-4 py-2.5">Data</th>
                <th className="px-4 py-2.5">Operação</th>
                <th className="px-4 py-2.5">Status</th>
                <th className="px-4 py-2.5">Solicitante</th>
                <th className="px-4 py-2.5">Detalhes</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-[var(--nite-border-subtle)]">
              {operations.length === 0 ? (
                <tr>
                  <td colSpan={5} className="px-4 py-8 text-center text-[var(--nite-text-muted)]">
                    Nenhuma operação registrada ainda.
                  </td>
                </tr>
              ) : (
                operations.map(({ approval, task }) => {
                  const statusMeta = APPROVAL_STATUS_META[approval.status] ?? {
                    label: approval.status,
                    className: "bg-white/10 text-[var(--nite-text-secondary)]",
                  };
                  const hasTechnicalDetails = Boolean(
                    approval.plan_output ||
                      approval.decision_note ||
                      task?.result ||
                      task?.error_message,
                  );

                  return (
                    <tr key={approval.id} className="align-top">
                      <td className="whitespace-nowrap px-4 py-3 font-mono text-[var(--nite-text-muted)]">
                        {new Date(approval.created_at).toLocaleString("pt-BR")}
                      </td>
                      <td className="px-4 py-3">
                        <div className="font-medium text-[var(--nite-text-primary)]">
                          {approval.summary}
                        </div>
                        <div className="mt-0.5 font-mono text-[10px] text-[var(--nite-text-muted)]">
                          {ACTION_LABELS[approval.action_name] ?? approval.action_name}
                        </div>
                      </td>
                      <td className="px-4 py-3">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <span className={`rounded px-2 py-0.5 font-mono text-[10px] uppercase ${statusMeta.className}`}>
                            {statusMeta.label}
                          </span>
                          {task && (
                            <span className={`rounded px-2 py-0.5 font-mono text-[10px] uppercase ${taskBadgeClass(task.status)}`}>
                              exec: {task.status}
                            </span>
                          )}
                        </div>
                      </td>
                      <td className="px-4 py-3 font-mono text-[var(--nite-text-secondary)]">
                        {approval.requested_by_actor}
                      </td>
                      <td className="px-4 py-3">
                        {hasTechnicalDetails ? (
                          <details className="max-w-md rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-2.5 py-1.5">
                            <summary className="cursor-pointer select-none font-mono text-[11px] text-[var(--nite-text-secondary)] hover:text-[var(--nite-brand-accent)]">
                              Ver detalhes
                            </summary>
                            <div className="mt-2 space-y-2 text-[11px]">
                              {approval.decision_note && (
                                <div>
                                  <div className="font-mono text-[10px] uppercase text-[var(--nite-text-muted)]">
                                    Confirmação
                                  </div>
                                  <div className="mt-0.5 text-[var(--nite-text-secondary)]">
                                    {approval.decision_note}
                                  </div>
                                </div>
                              )}
                              {task?.error_message && (
                                <div>
                                  <div className="font-mono text-[10px] uppercase text-[var(--nite-status-error)]">
                                    Erro da execução
                                  </div>
                                  <pre className="mt-0.5 max-h-40 overflow-auto whitespace-pre-wrap font-mono text-[10px] text-[var(--nite-status-error)]">
                                    {task.error_message}
                                  </pre>
                                </div>
                              )}
                              {task?.result != null && (
                                <div>
                                  <div className="font-mono text-[10px] uppercase text-[var(--nite-text-muted)]">
                                    Resultado
                                  </div>
                                  <pre className="mt-0.5 max-h-40 overflow-auto font-mono text-[10px] text-[var(--nite-text-secondary)]">
                                    {JSON.stringify(task.result, null, 2)}
                                  </pre>
                                </div>
                              )}
                              {approval.plan_output && (
                                <div>
                                  <div className="font-mono text-[10px] uppercase text-[var(--nite-text-muted)]">
                                    Resposta OpenTofu
                                  </div>
                                  <pre className="mt-0.5 max-h-56 overflow-auto whitespace-pre-wrap font-mono text-[10px] text-[var(--nite-text-secondary)]">
                                    {approval.plan_output}
                                  </pre>
                                </div>
                              )}
                            </div>
                          </details>
                        ) : (
                          <span className="font-mono text-[10px] text-[var(--nite-text-muted)]">—</span>
                        )}
                      </td>
                    </tr>
                  );
                })
              )}
            </tbody>
          </table>
        </div>
      </section>

      <section className="nite-card mb-6 overflow-hidden">
        <div className="border-b border-[var(--nite-border-subtle)] px-5 py-3.5">
          <h2 className="font-heading text-sm font-semibold">Fila de Tarefas</h2>
        </div>
        <div className="overflow-x-auto">
          <table className="w-full text-left text-xs">
            <thead className="border-b border-[var(--nite-border-subtle)] bg-white/[0.02] text-[var(--nite-text-muted)]">
              <tr>
                <th className="px-4 py-2.5">Tipo</th>
                <th className="px-4 py-2.5">Status</th>
                <th className="px-4 py-2.5">Progresso</th>
                <th className="px-4 py-2.5">Tentativas</th>
                <th className="px-4 py-2.5">ID</th>
                <th className="px-4 py-2.5">Atualizada</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-[var(--nite-border-subtle)]">
              {tasks.map((t) => (
                <tr key={t.id}>
                  <td className="px-4 py-2.5 font-mono text-[var(--nite-brand-accent)]">{t.task_type}</td>
                  <td className="px-4 py-2.5">
                    <span className={`rounded px-2 py-0.5 font-mono text-[10px] uppercase ${taskBadgeClass(t.status)}`}>
                      {t.status}
                    </span>
                  </td>
                  <td className="px-4 py-2.5 font-mono">{t.progress_pct}%</td>
                  <td className="px-4 py-2.5 font-mono">{t.attempts}/{t.max_attempts}</td>
                  <td className="px-4 py-2.5 font-mono text-[var(--nite-text-muted)]">{t.id}</td>
                  <td className="px-4 py-2.5 font-mono text-[var(--nite-text-muted)]">
                    {new Date(t.updated_at).toLocaleString("pt-BR")}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </section>

      <section className="nite-card overflow-hidden">
        <div className="border-b border-[var(--nite-border-subtle)] px-5 py-3.5">
          <h2 className="font-heading text-sm font-semibold">Eventos de Auditoria (Append-Only)</h2>
        </div>
        <div className="overflow-x-auto">
          <table className="w-full text-left text-xs">
            <thead className="border-b border-[var(--nite-border-subtle)] bg-white/[0.02] text-[var(--nite-text-muted)]">
              <tr>
                <th className="px-4 py-2.5">Ator</th>
                <th className="px-4 py-2.5">Ação</th>
                <th className="px-4 py-2.5">Política</th>
                <th className="px-4 py-2.5">Resultado</th>
                <th className="px-4 py-2.5">Data</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-[var(--nite-border-subtle)]">
              {(auditQuery.data ?? []).map((ev) => (
                <tr key={ev.id}>
                  <td className="px-4 py-2.5 font-mono text-[var(--nite-text-secondary)]">
                    {ev.actor_kind}
                  </td>
                  <td className="px-4 py-2.5 font-mono text-[var(--nite-brand-accent)]">{ev.action}</td>
                  <td className="px-4 py-2.5 font-mono">{ev.policy_decision}</td>
                  <td className="px-4 py-2.5 font-mono">{ev.outcome}</td>
                  <td className="px-4 py-2.5 font-mono text-[var(--nite-text-muted)]">
                    {new Date(ev.created_at).toLocaleString("pt-BR")}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </section>
    </AppShell>
  );
}
