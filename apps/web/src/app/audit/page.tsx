"use client";

import { useQuery } from "@tanstack/react-query";
import { AppShell } from "@/components/app-shell";
import { api } from "@/lib/api-client";

export default function AuditPage() {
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

  return (
    <AppShell>
      <div className="mb-6">
        <p className="font-mono text-xs uppercase tracking-widest text-[var(--nite-brand-accent)]">
          Rastreabilidade & Fila Apalis
        </p>
        <h1 className="nite-metal-text font-heading text-3xl font-bold">Tarefas & Auditoria</h1>
      </div>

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
              {(tasksQuery.data ?? []).map((t) => (
                <tr key={t.id}>
                  <td className="px-4 py-2.5 font-mono text-[var(--nite-brand-accent)]">{t.task_type}</td>
                  <td className="px-4 py-2.5">
                    <span
                      className={`rounded px-2 py-0.5 font-mono text-[10px] uppercase ${
                        t.status === "succeeded"
                          ? "bg-[var(--nite-status-done)]/15 text-[var(--nite-status-done)]"
                          : t.status === "failed"
                            ? "bg-[var(--nite-status-error)]/15 text-[var(--nite-status-error)]"
                            : "bg-[var(--nite-status-progress)]/15 text-[var(--nite-status-progress)]"
                      }`}
                    >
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
