"use client";

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { AlertTriangle, FlaskConical, Save } from "lucide-react";
import { useEffect, useState } from "react";
import { AppShell } from "@/components/app-shell";
import { api } from "@/lib/api-client";

export default function QuotasPage() {
  const qc = useQueryClient();
  const meQuery = useQuery({ queryKey: ["me"], queryFn: api.me, retry: false });
  const isAdmin = meQuery.data?.role === "admin";
  const quotasQuery = useQuery({ queryKey: ["quotas"], queryFn: api.getQuotas });
  const projectsQuery = useQuery({ queryKey: ["projects"], queryFn: api.listProjects });

  const [cpu, setCpu] = useState(8);
  const [ram, setRam] = useState(16384);
  const [disk, setDisk] = useState(200);
  const [vms, setVms] = useState(2);
  const [lxcs, setLxcs] = useState(5);
  const [note, setNote] = useState("");
  const [feedback, setFeedback] = useState<string | null>(null);
  const [selectedProject, setSelectedProject] = useState("");
  const [simCpu, setSimCpu] = useState(2);

  useEffect(() => {
    const q = quotasQuery.data;
    if (!q) return;
    setCpu(q.limits.max_cpu_cores);
    setRam(q.limits.max_memory_mib);
    setDisk(q.limits.max_storage_gib);
    setVms(q.limits.max_vms);
    setLxcs(q.limits.max_lxcs);
    setNote(q.note);
  }, [quotasQuery.data]);

  useEffect(() => {
    if (!selectedProject && projectsQuery.data?.length) {
      setSelectedProject(projectsQuery.data[0].id);
    }
  }, [projectsQuery.data, selectedProject]);

  const updateMutation = useMutation({
    mutationFn: () =>
      api.updateQuotas({
        max_cpu_cores: Number(cpu),
        max_memory_mib: Number(ram),
        max_storage_gib: Number(disk),
        max_vms: Number(vms),
        max_lxcs: Number(lxcs),
        warn_threshold_pct: 80,
        critical_threshold_pct: 90,
        note,
      }),
    onSuccess: () => {
      setFeedback("Política de cotas atualizada e auditada.");
      qc.invalidateQueries({ queryKey: ["quotas"] });
      qc.invalidateQueries({ queryKey: ["audit"] });
    },
    onError: (err) => setFeedback(err instanceof Error ? err.message : "Erro ao salvar cotas."),
  });

  const simMutation = useMutation({
    mutationFn: () =>
      api.reserveQuotaTest(selectedProject, {
        resource_type: "lxc",
        cpu_cores: Number(simCpu),
        memory_mib: 512,
        storage_gib: 10,
      }),
    onSuccess: (res) => {
      setFeedback(`Reserva dry-run aceita (${res.reservation_id}) e enfileirada na tarefa ${res.task.id}.`);
      qc.invalidateQueries({ queryKey: ["quotas"] });
      qc.invalidateQueries({ queryKey: ["tasks"] });
      qc.invalidateQueries({ queryKey: ["audit"] });
    },
    onError: (err) => setFeedback(err instanceof Error ? err.message : "Reserva recusada."),
  });

  const q = quotasQuery.data;
  const rows = q
    ? [
        { label: "vCPU", used: q.allocated.cpu_cores + q.reserved.cpu_cores, alloc: q.allocated.cpu_cores, res: q.reserved.cpu_cores, limit: q.limits.max_cpu_cores, unit: "cores" },
        { label: "RAM", used: q.allocated.memory_mib + q.reserved.memory_mib, alloc: q.allocated.memory_mib, res: q.reserved.memory_mib, limit: q.limits.max_memory_mib, unit: "MiB" },
        { label: "Armazenamento", used: q.allocated.storage_gib + q.reserved.storage_gib, alloc: q.allocated.storage_gib, res: q.reserved.storage_gib, limit: q.limits.max_storage_gib, unit: "GiB" },
        { label: "VMs", used: q.allocated.vms + q.reserved.vms, alloc: q.allocated.vms, res: q.reserved.vms, limit: q.limits.max_vms, unit: "unid." },
        { label: "LXCs", used: q.allocated.lxcs + q.reserved.lxcs, alloc: q.allocated.lxcs, res: q.reserved.lxcs, limit: q.limits.max_lxcs, unit: "unid." },
      ]
    : [];

  return (
    <AppShell>
      <div className="mb-6">
        <p className="font-mono text-xs uppercase tracking-widest text-[var(--nite-brand-accent)]">
          Governança & Capacidade
        </p>
        <h1 className="nite-metal-text font-heading text-3xl font-bold">Cotas</h1>
      </div>

      {q?.is_placeholder && (
        <div className="mb-5 flex items-center gap-2 rounded-lg border border-[var(--nite-status-warning)]/30 bg-[var(--nite-status-warning)]/10 px-4 py-3 text-xs text-[var(--nite-status-warning)]">
          <AlertTriangle className="h-4 w-4 shrink-0" />
          <span>{q.note}</span>
        </div>
      )}

      {feedback && (
        <div className="nite-card mb-5 px-4 py-3 font-mono text-xs text-[var(--nite-brand-accent)]">
          {feedback}
        </div>
      )}

      <div className="mb-6 grid gap-4 md:grid-cols-5">
        {rows.map((r) => {
          const pct = r.limit > 0 ? Math.min(100, Math.round((r.used / r.limit) * 100)) : 0;
          const color =
            pct >= 90
              ? "bg-[var(--nite-status-error)]"
              : pct >= 80
                ? "bg-[var(--nite-status-warning)]"
                : "bg-[var(--nite-brand-accent)]";
          return (
            <div key={r.label} className="nite-card p-4">
              <div className="text-xs text-[var(--nite-text-secondary)]">{r.label}</div>
              <div className="mt-1 font-mono text-lg font-semibold">
                {r.used} / {r.limit}
              </div>
              <div className="text-[11px] text-[var(--nite-text-muted)]">
                Aloc: {r.alloc} · Res: {r.res} {r.unit}
              </div>
              <div className="mt-3 h-1.5 w-full overflow-hidden rounded-full bg-white/10">
                <div className={`h-full ${color}`} style={{ width: `${pct}%` }} />
              </div>
            </div>
          );
        })}
      </div>

      {isAdmin && <div className="grid gap-6 lg:grid-cols-2">
        <form
          onSubmit={(e) => {
            e.preventDefault();
            updateMutation.mutate();
          }}
          className="nite-card space-y-4 p-5"
        >
          <h2 className="flex items-center gap-2 font-heading text-base font-semibold">
            <Save className="h-4 w-4 text-[var(--nite-brand-accent)]" />
            Política do Tenant NITE
          </h2>
          <div className="grid grid-cols-2 gap-3 text-xs">
            <label className="space-y-1">
              <span className="text-[var(--nite-text-secondary)]">Max vCPU</span>
              <input type="number" min={0} value={cpu} onChange={(e) => setCpu(Number(e.target.value))} className="w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-3 py-2 font-mono" />
            </label>
            <label className="space-y-1">
              <span className="text-[var(--nite-text-secondary)]">Max RAM (MiB)</span>
              <input type="number" min={0} value={ram} onChange={(e) => setRam(Number(e.target.value))} className="w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-3 py-2 font-mono" />
            </label>
            <label className="space-y-1">
              <span className="text-[var(--nite-text-secondary)]">Max Storage (GiB)</span>
              <input type="number" min={0} value={disk} onChange={(e) => setDisk(Number(e.target.value))} className="w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-3 py-2 font-mono" />
            </label>
            <label className="space-y-1">
              <span className="text-[var(--nite-text-secondary)]">Max VMs</span>
              <input type="number" min={0} value={vms} onChange={(e) => setVms(Number(e.target.value))} className="w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-3 py-2 font-mono" />
            </label>
            <label className="space-y-1">
              <span className="text-[var(--nite-text-secondary)]">Max LXCs</span>
              <input type="number" min={0} value={lxcs} onChange={(e) => setLxcs(Number(e.target.value))} className="w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-3 py-2 font-mono" />
            </label>
          </div>
          <button type="submit" disabled={updateMutation.isPending} className="nite-btn-primary px-4 py-2 text-sm font-medium">
            Salvar Limites
          </button>
        </form>

        <div className="nite-card space-y-4 p-5">
          <h2 className="flex items-center gap-2 font-heading text-base font-semibold">
            <FlaskConical className="h-4 w-4 text-[var(--nite-brand-accent)]" />
            Simular Reserva Transacional (Dry-Run)
          </h2>
          <p className="text-xs text-[var(--nite-text-secondary)]">
            Executa reserva real com lock <code className="font-mono">SELECT ... FOR UPDATE</code> no PostgreSQL e enfileira validação no worker Apalis (nada é criado no Proxmox).
          </p>
          <div className="space-y-3 text-xs">
            <label className="block space-y-1">
              <span className="text-[var(--nite-text-secondary)]">Projeto</span>
              <select
                value={selectedProject}
                onChange={(e) => setSelectedProject(e.target.value)}
                className="w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-3 py-2"
              >
                {(projectsQuery.data ?? []).map((p) => (
                  <option key={p.id} value={p.id}>{p.name} ({p.slug})</option>
                ))}
              </select>
            </label>
            <label className="block space-y-1">
              <span className="text-[var(--nite-text-secondary)]">vCPUs solicitados</span>
              <input
                type="number"
                min={1}
                value={simCpu}
                onChange={(e) => setSimCpu(Number(e.target.value))}
                className="w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-3 py-2 font-mono"
              />
            </label>
          </div>
          <button
            onClick={() => simMutation.mutate()}
            disabled={!selectedProject || simMutation.isPending}
            className="nite-btn-ghost px-4 py-2 text-sm font-medium disabled:opacity-50"
          >
            Testar Reserva no Banco + Fila
          </button>
        </div>
      </div>}
    </AppShell>
  );
}
