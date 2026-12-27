"use client";

import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useRouter } from "next/navigation";
import { AlertTriangle, CheckCircle2, Cpu, HardDrive, RefreshCw, Server, ShieldCheck } from "lucide-react";
import { useEffect, useState } from "react";
import { AppShell } from "@/components/app-shell";
import { ApiClientError, api, formatBytes, type TaskEventDto } from "@/lib/api-client";

export default function ClusterPage() {
  const qc = useQueryClient();
  const router = useRouter();
  const meQuery = useQuery({ queryKey: ["me"], queryFn: api.me, retry: false });
  const isAdmin = meQuery.data?.role === "admin";
  const isUnauthorized = meQuery.error instanceof ApiClientError && meQuery.error.status === 401;
  useEffect(() => {
    if (isUnauthorized) {
      router.replace("/login");
    } else if (meQuery.data && !isAdmin) {
      router.replace("/projects");
    }
  }, [meQuery.data, isAdmin, isUnauthorized, router]);
  const [syncMessage, setSyncMessage] = useState<string | null>(null);
  const [syncProgress, setSyncProgress] = useState<number | null>(null);
  const [syncing, setSyncing] = useState(false);

  const overviewQuery = useQuery({
    queryKey: ["cluster-overview"],
    queryFn: api.clusterOverview,
    refetchInterval: 15_000,
    enabled: isAdmin,
  });

  async function handleSync() {
    setSyncing(true);
    setSyncProgress(0);
    setSyncMessage("Enfileirando sincronização somente-leitura...");
    try {
      const task = await api.syncCluster();
      const es = new EventSource(`/api/v1/tasks/${task.id}/events`, { withCredentials: true });
      es.addEventListener("task_events", (ev) => {
        const events = JSON.parse((ev as MessageEvent).data) as TaskEventDto[];
        if (events.length === 0) return;
        const last = events[events.length - 1];
        setSyncProgress(last.progress_pct);
        setSyncMessage(last.message);
        if (["succeeded", "failed", "cancelled"].includes(last.status)) {
          es.close();
          setSyncing(false);
          qc.invalidateQueries({ queryKey: ["cluster-overview"] });
          qc.invalidateQueries({ queryKey: ["tasks"] });
          qc.invalidateQueries({ queryKey: ["audit"] });
        }
      });
      es.onerror = () => {
        es.close();
        setSyncing(false);
      };
    } catch (err) {
      setSyncing(false);
      setSyncProgress(null);
      setSyncMessage(err instanceof Error ? err.message : "Erro ao sincronizar inventário.");
    }
  }

  const ov = overviewQuery.data;

  const statusColor =
    ov?.status === "connected"
      ? "text-[var(--nite-status-done)] border-[var(--nite-status-done)]/30 bg-[var(--nite-status-done)]/10"
      : ov?.status === "unconfigured"
        ? "text-[var(--nite-status-warning)] border-[var(--nite-status-warning)]/30 bg-[var(--nite-status-warning)]/10"
        : "text-[var(--nite-status-error)] border-[var(--nite-status-error)]/30 bg-[var(--nite-status-error)]/10";

  if (meQuery.isLoading || isUnauthorized || (meQuery.data && !isAdmin)) {
    return (
      <div className="flex min-h-screen items-center justify-center text-sm text-[var(--nite-text-muted)]">
        {meQuery.isLoading ? "Verificando sessão..." : "Redirecionando..."}
      </div>
    );
  }

  if (meQuery.error) {
    return (
      <div className="flex min-h-screen items-center justify-center px-6 text-sm text-[var(--nite-status-error)]">
        Não foi possível validar sua sessão. Atualize a página para tentar novamente.
      </div>
    );
  }

  if (!isAdmin) return null;

  return (
    <AppShell>
      <div className="mb-6 flex flex-wrap items-start justify-between gap-4">
        <div>
          <p className="font-mono text-xs uppercase tracking-widest text-[var(--nite-brand-accent)]">
            Infraestrutura
          </p>
          <h1 className="nite-metal-text font-heading text-3xl font-bold">
            Cluster Proxmox VE
          </h1>
          <p className="mt-1 text-sm text-[var(--nite-text-secondary)]">
            Monitoramento somente-leitura via failover em <code className="font-mono">10.77.0.1</code> e{" "}
            <code className="font-mono">10.77.0.2</code>.
          </p>
        </div>

        <button
          onClick={handleSync}
          disabled={syncing}
          className="nite-btn-primary flex items-center gap-2 px-4 py-2 text-sm font-medium disabled:opacity-60"
        >
          <RefreshCw className={`h-4 w-4 ${syncing ? "animate-spin" : ""}`} />
          <span>{syncing ? "Sincronizando..." : "Sincronizar Inventário"}</span>
        </button>
      </div>

      {syncMessage && (
        <div className="nite-card mb-5 p-3.5 text-xs">
          <div className="flex items-center justify-between gap-4">
            <span className="text-[var(--nite-text-primary)]">{syncMessage}</span>
            {syncProgress != null && (
              <span className="font-mono text-[var(--nite-brand-accent)]">{syncProgress}%</span>
            )}
          </div>
          {syncProgress != null && (
            <div className="mt-2 h-1.5 w-full overflow-hidden rounded-full bg-white/10">
              <div
                className="h-full bg-[var(--nite-brand-accent)] transition-all"
                style={{ width: `${syncProgress}%` }}
              />
            </div>
          )}
        </div>
      )}

      {ov && (
        <div className={`mb-6 flex flex-wrap items-center justify-between gap-3 rounded-lg border px-4 py-3 text-sm ${statusColor}`}>
          <div className="flex items-center gap-2.5">
            {ov.status === "connected" ? (
              <CheckCircle2 className="h-4 w-4 shrink-0" />
            ) : (
              <AlertTriangle className="h-4 w-4 shrink-0" />
            )}
            <span>
              {ov.status === "connected"
                ? `Conectado a ${ov.active_endpoint ?? "—"} · ${ov.cluster_name ?? "Cluster"} (${ov.pve_version ?? "PVE"}) · Quorum: ${ov.quorate ? "Yes" : "No"}`
                : ov.message}
            </span>
          </div>
          <span className="flex items-center gap-1 rounded border border-current/30 px-2 py-0.5 font-mono text-[11px]">
            <ShieldCheck className="h-3.5 w-3.5" />
            PVEAuditor / GET-only
          </span>
        </div>
      )}

      {ov?.status === "unconfigured" && (
        <div className="nite-card mb-6 p-4 text-xs text-[var(--nite-text-secondary)]">
          <div className="mb-1.5 font-medium text-[var(--nite-text-primary)]">
            Como habilitar a leitura real do cluster (10.77.0.1 / 10.77.0.2):
          </div>
          <ol className="list-inside list-decimal space-y-1">
            <li>No Proxmox, crie o usuário <code className="font-mono text-[var(--nite-brand-accent)]">nightly-ro@pve</code> e o token <code className="font-mono text-[var(--nite-brand-accent)]">inventory</code> com papel <code className="font-mono">PVEAuditor</code> em <code className="font-mono">/</code>.</li>
            <li>Preencha <code className="font-mono">PROXMOX_API_TOKEN_ID</code> e <code className="font-mono">PROXMOX_API_TOKEN_SECRET</code> no arquivo <code className="font-mono">.env</code> local.</li>
            <li>Reinicie a API/worker e clique em <strong>Sincronizar Inventário</strong>.</li>
          </ol>
        </div>
      )}

      <section className="mb-8 grid gap-4 md:grid-cols-3">
        {(ov?.nodes ?? []).map((node) => {
          const memPct =
            node.memory_used_bytes != null && node.memory_total_bytes
              ? Math.min(100, Math.round((node.memory_used_bytes / node.memory_total_bytes) * 100))
              : null;
          return (
            <div key={node.name} className="nite-card p-5">
              <div className="mb-3 flex items-start justify-between">
                <div>
                  <div className="flex items-center gap-2">
                    <Server className="h-4 w-4 text-[var(--nite-brand-accent)]" />
                    <h2 className="font-heading text-base font-semibold">{node.name}</h2>
                  </div>
                  <div className="mt-0.5 font-mono text-xs text-[var(--nite-text-muted)]">
                    {node.ip_hint ?? "—"}
                  </div>
                </div>
                <span
                  className={`rounded px-2 py-0.5 font-mono text-[10px] uppercase ${
                    node.online
                      ? "bg-[var(--nite-status-done)]/15 text-[var(--nite-status-done)]"
                      : node.status === "awaiting_token"
                        ? "bg-[var(--nite-status-warning)]/15 text-[var(--nite-status-warning)]"
                        : "bg-[var(--nite-status-error)]/15 text-[var(--nite-status-error)]"
                  }`}
                >
                  {node.status}
                </span>
              </div>

              <div className="space-y-3 text-xs">
                <div>
                  <div className="mb-1 flex items-center justify-between text-[var(--nite-text-secondary)]">
                    <span className="flex items-center gap-1">
                      <Cpu className="h-3.5 w-3.5" /> CPU
                    </span>
                    <span className="font-mono">
                      {node.cpu_usage_pct != null ? `${node.cpu_usage_pct}%` : "—"}
                      {node.cpu_cores != null ? ` (${node.cpu_cores} cores)` : ""}
                    </span>
                  </div>
                  <div className="h-1.5 w-full overflow-hidden rounded-full bg-white/10">
                    <div
                      className="h-full bg-[var(--nite-brand-primary)]"
                      style={{ width: `${node.cpu_usage_pct ?? 0}%` }}
                    />
                  </div>
                </div>

                <div>
                  <div className="mb-1 flex items-center justify-between text-[var(--nite-text-secondary)]">
                    <span className="flex items-center gap-1">
                      <HardDrive className="h-3.5 w-3.5" /> RAM
                    </span>
                    <span className="font-mono">
                      {memPct != null
                        ? `${formatBytes(node.memory_used_bytes)} / ${formatBytes(node.memory_total_bytes)}`
                        : "—"}
                    </span>
                  </div>
                  <div className="h-1.5 w-full overflow-hidden rounded-full bg-white/10">
                    <div
                      className="h-full bg-[var(--nite-brand-accent)]"
                      style={{ width: `${memPct ?? 0}%` }}
                    />
                  </div>
                </div>
              </div>
            </div>
          );
        })}
      </section>

      <section className="nite-card overflow-hidden">
        <div className="flex items-center justify-between border-b border-[var(--nite-border-subtle)] px-5 py-3.5">
          <h2 className="font-heading text-sm font-semibold">VMs & Containers LXC (inventário read-only)</h2>
          <span className="font-mono text-xs text-[var(--nite-text-muted)]">
            {ov?.guests.length ?? 0} recurso(s)
          </span>
        </div>

        <div className="overflow-x-auto">
          <table className="w-full text-left text-sm">
            <thead className="border-b border-[var(--nite-border-subtle)] bg-white/[0.02] text-xs text-[var(--nite-text-muted)]">
              <tr>
                <th className="px-5 py-2.5 font-medium">VMID</th>
                <th className="px-5 py-2.5 font-medium">Nome</th>
                <th className="px-5 py-2.5 font-medium">Tipo</th>
                <th className="px-5 py-2.5 font-medium">Nó</th>
                <th className="px-5 py-2.5 font-medium">Status</th>
                <th className="px-5 py-2.5 font-medium">CPU</th>
                <th className="px-5 py-2.5 font-medium">RAM</th>
                <th className="px-5 py-2.5 font-medium">Disco</th>
              </tr>
            </thead>
            <tbody className="divide-y divide-[var(--nite-border-subtle)]">
              {(ov?.guests ?? []).length === 0 ? (
                <tr>
                  <td colSpan={8} className="px-5 py-8 text-center text-xs text-[var(--nite-text-muted)]">
                    Nenhum recurso retornado ainda.
                  </td>
                </tr>
              ) : (
                ov?.guests.map((g) => (
                  <tr key={g.vmid} className="hover:bg-white/[0.02]">
                    <td className="px-5 py-3 font-mono text-xs text-[var(--nite-brand-accent)]">
                      {g.vmid}
                    </td>
                    <td className="px-5 py-3 font-medium">{g.name}</td>
                    <td className="px-5 py-3 font-mono text-xs uppercase text-[var(--nite-text-secondary)]">
                      {g.resource_type}
                    </td>
                    <td className="px-5 py-3 font-mono text-xs">{g.node}</td>
                    <td className="px-5 py-3">
                      <span
                        className={`rounded px-2 py-0.5 font-mono text-[10px] uppercase ${
                          g.status === "running"
                            ? "bg-[var(--nite-status-done)]/15 text-[var(--nite-status-done)]"
                            : "bg-white/10 text-[var(--nite-text-secondary)]"
                        }`}
                      >
                        {g.status}
                      </span>
                    </td>
                    <td className="px-5 py-3 font-mono text-xs">
                      {g.cpu_usage_pct != null ? `${g.cpu_usage_pct}%` : "—"}
                    </td>
                    <td className="px-5 py-3 font-mono text-xs">
                      {formatBytes(g.memory_used_bytes)} / {formatBytes(g.memory_total_bytes)}
                    </td>
                    <td className="px-5 py-3 font-mono text-xs">{formatBytes(g.disk_total_bytes)}</td>
                  </tr>
                ))
              )}
            </tbody>
          </table>
        </div>
      </section>
    </AppShell>
  );
}
