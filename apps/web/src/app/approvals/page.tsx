"use client";

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { AlertTriangle, CheckCircle2, FileCode2, ShieldAlert, XCircle } from "lucide-react";
import { useState } from "react";
import { AppShell } from "@/components/app-shell";
import { api, type TaskEventDto } from "@/lib/api-client";

export default function ApprovalsPage() {
  const qc = useQueryClient();
  const [message, setMessage] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const statusQuery = useQuery({
    queryKey: ["provisioning-status"],
    queryFn: api.provisioningStatus,
  });

  const approvalsQuery = useQuery({
    queryKey: ["approvals"],
    queryFn: api.listApprovals,
    refetchInterval: 5_000,
  });

  function watchTask(taskId: string) {
    const es = new EventSource(`/api/v1/tasks/${taskId}/events`, { withCredentials: true });
    es.addEventListener("task_events", (ev) => {
      const events = JSON.parse((ev as MessageEvent).data) as TaskEventDto[];
      if (!events.length) return;
      const last = events[events.length - 1];
      setMessage(`[${last.progress_pct}%] ${last.message}`);
      if (["succeeded", "failed", "cancelled"].includes(last.status)) {
        es.close();
        qc.invalidateQueries({ queryKey: ["approvals"] });
        qc.invalidateQueries({ queryKey: ["resources"] });
        qc.invalidateQueries({ queryKey: ["quotas"] });
        qc.invalidateQueries({ queryKey: ["tasks"] });
      }
    });
    es.onerror = () => es.close();
  }

  const planMutation = useMutation({
    mutationFn: (id: string) => api.planApproval(id),
    onSuccess: (task) => {
      setError(null);
      setMessage(`Gerando prévia tofu plan (tarefa ${task.id})...`);
      watchTask(task.id);
    },
    onError: (err) => setError(err instanceof Error ? err.message : "Erro ao gerar plan."),
  });

  const approveMutation = useMutation({
    mutationFn: (id: string) => api.approveApproval(id, "Aprovado via painel Nightly"),
    onSuccess: (res) => {
      setError(null);
      setMessage(`Aprovado! Worker executando tarefa ${res.task.id}...`);
      watchTask(res.task.id);
      qc.invalidateQueries({ queryKey: ["approvals"] });
    },
    onError: (err) => setError(err instanceof Error ? err.message : "Erro ao aprovar."),
  });

  const rejectMutation = useMutation({
    mutationFn: (id: string) => api.rejectApproval(id, "Rejeitado pelo administrador"),
    onSuccess: () => {
      setError(null);
      setMessage("Solicitação rejeitada. Cotas e VMID reservados foram liberados.");
      qc.invalidateQueries({ queryKey: ["approvals"] });
      qc.invalidateQueries({ queryKey: ["resources"] });
      qc.invalidateQueries({ queryKey: ["quotas"] });
    },
    onError: (err) => setError(err instanceof Error ? err.message : "Erro ao rejeitar."),
  });

  const ps = statusQuery.data;

  return (
    <AppShell>
      <div className="mb-6">
        <p className="font-mono text-xs uppercase tracking-widest text-[var(--nite-brand-accent)]">
          Governança & Gate Obrigatório
        </p>
        <h1 className="nite-metal-text font-heading text-3xl font-bold">Aprovações Humanas</h1>
        <p className="mt-1 text-sm text-[var(--nite-text-secondary)]">
          Nenhuma ação mutável da UI ou da IA é executada no Proxmox sem aprovação explícita nesta fila.
        </p>
      </div>

      {ps && (
        <div
          className={`mb-5 flex flex-wrap items-center justify-between gap-3 rounded-lg border px-4 py-3 text-xs ${
            ps.provision_token_configured && ps.tofu_available
              ? "border-[var(--nite-status-done)]/30 bg-[var(--nite-status-done)]/10 text-[var(--nite-status-done)]"
              : "border-[var(--nite-status-warning)]/30 bg-[var(--nite-status-warning)]/10 text-[var(--nite-status-warning)]"
          }`}
        >
          <div className="flex items-center gap-2">
            {ps.provision_token_configured && ps.tofu_available ? (
              <CheckCircle2 className="h-4 w-4 shrink-0" />
            ) : (
              <AlertTriangle className="h-4 w-4 shrink-0" />
            )}
            <span>
              Token de provisionamento ({ps.provision_token_id ?? "nightly-prov@pve!opentofu"}):{" "}
              <strong>{ps.provision_token_configured ? "configurado" : "pendente no .env"}</strong> · OpenTofu:{" "}
              <strong>{ps.tofu_available ? "pronto" : "não encontrado"}</strong> · State backend:{" "}
              <code className="font-mono">{ps.state_backend}</code>
              {ps.state_backend === "pg" ? ` (${ps.pg_schema})` : ""}
            </span>
          </div>
        </div>
      )}

      {message && (
        <div className="nite-card mb-4 px-4 py-3 font-mono text-xs text-[var(--nite-brand-accent)]">
          {message}
        </div>
      )}
      {error && (
        <div className="nite-card mb-4 border-[var(--nite-status-error)]/40 bg-[var(--nite-status-error)]/10 px-4 py-3 text-xs text-[var(--nite-status-error)]">
          {error}
        </div>
      )}

      <div className="space-y-4">
        {(approvalsQuery.data ?? []).length === 0 ? (
          <div className="nite-card p-8 text-center text-sm text-[var(--nite-text-muted)]">
            Nenhuma solicitação de aprovação registrada ainda.
          </div>
        ) : (
          (approvalsQuery.data ?? []).map((a) => {
            const isPending = a.status === "pending";
            const isDestructive = a.risk_level === "destructive";
            const requiresPlan = [
              "create_lxc",
              "create_vm",
              "resize_resource",
              "delete_resource",
            ].includes(a.action_name);
            return (
              <div key={a.id} className="nite-card p-5">
                <div className="flex flex-wrap items-start justify-between gap-4">
                  <div className="space-y-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <ShieldAlert
                        className={`h-4 w-4 ${
                          isDestructive
                            ? "text-[var(--nite-status-error)]"
                            : "text-[var(--nite-status-warning)]"
                        }`}
                      />
                      <span className="font-heading text-base font-semibold">{a.summary}</span>
                    </div>
                    <div className="flex flex-wrap gap-2 font-mono text-[11px] text-[var(--nite-text-muted)]">
                      <span>ação: {a.action_name}</span>
                      <span>·</span>
                      <span>solicitante: {a.requested_by_actor}</span>
                      <span>·</span>
                      <span
                        className={
                          isDestructive
                            ? "text-[var(--nite-status-error)]"
                            : "text-[var(--nite-status-warning)]"
                        }
                      >
                        risco: {a.risk_level}
                      </span>
                      <span>·</span>
                      <span>status: {a.status}</span>
                    </div>
                  </div>

                  {isPending && (
                    <div className="flex flex-wrap items-center gap-2">
                      {requiresPlan && (
                        <button
                          onClick={() => planMutation.mutate(a.id)}
                          className="nite-btn-ghost flex items-center gap-1.5 px-3 py-1.5 text-xs"
                        >
                          <FileCode2 className="h-3.5 w-3.5" />
                          Gerar tofu plan
                        </button>
                      )}
                      <button
                        onClick={() => approveMutation.mutate(a.id)}
                        disabled={
                          approveMutation.isPending ||
                          planMutation.isPending ||
                          (requiresPlan && !a.plan_output)
                        }
                        title={
                          requiresPlan && !a.plan_output
                            ? "Gere e aguarde o plano OpenTofu antes de aprovar."
                            : undefined
                        }
                        className="nite-btn-primary flex items-center gap-1.5 px-3 py-1.5 text-xs"
                      >
                        <CheckCircle2 className="h-3.5 w-3.5" />
                        Aprovar e Executar
                      </button>
                      <button
                        onClick={() => rejectMutation.mutate(a.id)}
                        className="nite-btn-ghost flex items-center gap-1.5 px-3 py-1.5 text-xs text-[var(--nite-status-error)]"
                      >
                        <XCircle className="h-3.5 w-3.5" />
                        Rejeitar
                      </button>
                    </div>
                  )}
                </div>

                {a.plan_output && (
                  <details className="mt-3 rounded border border-[var(--nite-border-subtle)] bg-[#09090a] p-3">
                    <summary className="cursor-pointer font-mono text-xs text-[var(--nite-brand-accent)]">
                      Ver saída OpenTofu (sanitizada)
                    </summary>
                    <pre className="mt-2 max-h-64 overflow-auto font-mono text-[11px] text-[var(--nite-text-secondary)]">
                      {a.plan_output}
                    </pre>
                  </details>
                )}
              </div>
            );
          })
        )}
      </div>
    </AppShell>
  );
}
