"use client";

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Boxes, Play, Plus, Power, RotateCw, Scaling, Trash2 } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { AppShell } from "@/components/app-shell";
import { api } from "@/lib/api-client";

export default function ResourcesPage() {
  const qc = useQueryClient();
  const projectsQuery = useQuery({ queryKey: ["projects"], queryFn: api.listProjects });
  const catalogQuery = useQuery({ queryKey: ["cluster-catalog"], queryFn: api.clusterCatalog });
  const resourcesQuery = useQuery({
    queryKey: ["resources"],
    queryFn: api.listResources,
    refetchInterval: 8_000,
  });

  const [projectId, setProjectId] = useState("");
  const [resourceType, setResourceType] = useState<"lxc" | "vm">("lxc");
  const [hostname, setHostname] = useState("");
  const [sshPublicKey, setSshPublicKey] = useState("");
  const [node, setNode] = useState("datacenter01");
  const [template, setTemplate] = useState("");
  const [storagePool, setStoragePool] = useState("local-zfs");
  const [bridge, setBridge] = useState("vmbr0");
  const [cpuCores, setCpuCores] = useState(1);
  const [memoryMib, setMemoryMib] = useState(512);
  const [storageGib, setStorageGib] = useState(8);
  const [feedback, setFeedback] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const onlineNodes = useMemo(
    () => (catalogQuery.data?.nodes ?? []).filter((n) => n.online),
    [catalogQuery.data?.nodes],
  );

  const matchingTemplates = useMemo(() => {
    const targetContent = resourceType === "lxc" ? "vztmpl" : "iso";
    return (catalogQuery.data?.templates ?? []).filter(
      (t) => t.content_type === targetContent && t.node === node,
    );
  }, [catalogQuery.data?.templates, node, resourceType]);

  const matchingBridges = useMemo(
    () => (catalogQuery.data?.bridges ?? []).filter((b) => b.node === node),
    [catalogQuery.data?.bridges, node],
  );

  useEffect(() => {
    if (!projectId && projectsQuery.data?.length) setProjectId(projectsQuery.data[0].id);
  }, [projectsQuery.data, projectId]);

  useEffect(() => {
    if (onlineNodes.length && !onlineNodes.some((n) => n.name === node)) {
      setNode(onlineNodes[0].name);
    }
  }, [onlineNodes, node]);

  useEffect(() => {
    if (matchingTemplates.length && !matchingTemplates.some((t) => t.volid === template)) {
      setTemplate(matchingTemplates[0].volid);
    }
  }, [matchingTemplates, template]);

  useEffect(() => {
    if (matchingBridges.length && !matchingBridges.some((b) => b.iface === bridge)) {
      setBridge(matchingBridges[0].iface);
    }
  }, [matchingBridges, bridge]);

  const proposeMutation = useMutation({
    mutationFn: () =>
      api.proposeResource(projectId, {
        resource_type: resourceType,
        hostname,
        node,
        template,
        storage_pool: storagePool,
        bridge,
        ssh_public_key: resourceType === "lxc" ? sshPublicKey.trim() : undefined,
        cpu_cores: Number(cpuCores),
        memory_mib: Number(memoryMib),
        storage_gib: Number(storageGib),
      }),
    onSuccess: (res) => {
      setHostname("");
      setSshPublicKey("");
      setError(null);
      setFeedback(
        `Proposta registrada! VMID ${res.resource.vmid} reservado e aguardando aprovação humana em /approvals (${res.approval.id}).`,
      );
      qc.invalidateQueries({ queryKey: ["resources"] });
      qc.invalidateQueries({ queryKey: ["approvals"] });
      qc.invalidateQueries({ queryKey: ["quotas"] });
    },
    onError: (err) => {
      setFeedback(null);
      setError(err instanceof Error ? err.message : "Erro ao propor recurso.");
    },
  });

  const actionMutation = useMutation({
    mutationFn: ({ id, action, cpu_cores, memory_mib, storage_gib }: {
      id: string;
      action: string;
      cpu_cores?: number;
      memory_mib?: number;
      storage_gib?: number;
    }) => api.proposeResourceAction(id, { action, cpu_cores, memory_mib, storage_gib }),
    onSuccess: (approval) => {
      setError(null);
      setFeedback(`Ação '${approval.action_name}' enviada para /approvals (${approval.id}).`);
      qc.invalidateQueries({ queryKey: ["approvals"] });
    },
    onError: (err) => {
      setFeedback(null);
      setError(err instanceof Error ? err.message : "Erro ao propor ação.");
    },
  });

  const proposeResize = (resource: {
    id: string;
    cpu_cores: number;
    memory_mib: number;
    storage_gib: number;
  }) => {
    const cpu = window.prompt("Novo número de vCPU:", String(resource.cpu_cores));
    if (cpu === null) return;
    const memory = window.prompt("Nova RAM em MiB:", String(resource.memory_mib));
    if (memory === null) return;
    const storage = window.prompt("Novo disco em GiB (não pode reduzir):", String(resource.storage_gib));
    if (storage === null) return;

    const cpuCores = Number(cpu);
    const memoryMib = Number(memory);
    const storageGib = Number(storage);
    if (![cpuCores, memoryMib, storageGib].every(Number.isSafeInteger) || cpuCores < 1 || memoryMib < 1 || storageGib < resource.storage_gib) {
      setFeedback(null);
      setError("Informe vCPU e RAM positivos e um disco igual ou maior que o atual.");
      return;
    }
    actionMutation.mutate({
      id: resource.id,
      action: "resize_resource",
      cpu_cores: cpuCores,
      memory_mib: memoryMib,
      storage_gib: storageGib,
    });
  };

  return (
    <AppShell>
      <div className="mb-6">
        <p className="font-mono text-xs uppercase tracking-widest text-[var(--nite-brand-accent)]">
          OpenTofu + Aprovação Humana
        </p>
        <h1 className="nite-metal-text font-heading text-3xl font-bold">Recursos Gerenciados</h1>
        <p className="mt-1 text-sm text-[var(--nite-text-secondary)]">
          Toda criação, redimensionamento, energia ou exclusão gera uma solicitação pendente em{" "}
          <code className="font-mono text-[var(--nite-brand-accent)]">/approvals</code> antes de tocar no Proxmox.
        </p>
      </div>

      {feedback && (
        <div className="nite-card mb-5 border-[var(--nite-status-done)]/30 bg-[var(--nite-status-done)]/10 px-4 py-3 text-xs text-[var(--nite-status-done)]">
          {feedback}
        </div>
      )}
      {error && (
        <div className="nite-card mb-5 border-[var(--nite-status-error)]/40 bg-[var(--nite-status-error)]/10 px-4 py-3 text-xs text-[var(--nite-status-error)]">
          {error}
        </div>
      )}

      <div className="grid gap-6 lg:grid-cols-3">
        <form
          onSubmit={(e) => {
            e.preventDefault();
            proposeMutation.mutate();
          }}
          className="nite-card h-fit space-y-3 p-5 text-xs"
        >
          <h2 className="flex items-center gap-2 font-heading text-base font-semibold text-[var(--nite-text-primary)]">
            <Plus className="h-4 w-4 text-[var(--nite-brand-accent)]" />
            Propor Novo Recurso
          </h2>

          <label className="block space-y-1">
            <span className="text-[var(--nite-text-secondary)]">Projeto</span>
            <select
              required
              value={projectId}
              onChange={(e) => setProjectId(e.target.value)}
              className="w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-3 py-2"
            >
              {(projectsQuery.data ?? []).map((p) => (
                <option key={p.id} value={p.id}>
                  {p.name} ({p.slug})
                </option>
              ))}
            </select>
          </label>

          <div className="grid grid-cols-2 gap-2">
            <button
              type="button"
              onClick={() => setResourceType("lxc")}
              className={`rounded border px-3 py-2 font-mono text-xs ${
                resourceType === "lxc"
                  ? "border-[var(--nite-brand-accent)] bg-[var(--nite-brand-soft)] text-white"
                  : "border-[var(--nite-border-subtle)] text-[var(--nite-text-secondary)]"
              }`}
            >
              LXC (200+)
            </button>
            <button
              type="button"
              onClick={() => setResourceType("vm")}
              className={`rounded border px-3 py-2 font-mono text-xs ${
                resourceType === "vm"
                  ? "border-[var(--nite-brand-accent)] bg-[var(--nite-brand-soft)] text-white"
                  : "border-[var(--nite-border-subtle)] text-[var(--nite-text-secondary)]"
              }`}
            >
              VM (100+)
            </button>
          </div>

          <label className="block space-y-1">
            <span className="text-[var(--nite-text-secondary)]">Hostname</span>
            <input
              required
              value={hostname}
              onChange={(e) => setHostname(e.target.value)}
              placeholder="ex.: api-teste"
              className="w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-3 py-2 font-mono"
            />
          </label>

          {resourceType === "lxc" ? (
            <label className="block space-y-1">
              <span className="text-[var(--nite-text-secondary)]">Chave pública SSH do root</span>
              <input
                required
                value={sshPublicKey}
                onChange={(e) => setSshPublicKey(e.target.value)}
                placeholder="ssh-ed25519 AAAA... estudante@nite"
                className="w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-3 py-2 font-mono text-[11px]"
              />
              <span className="block text-[10px] text-[var(--nite-text-muted)]">
                Cole somente a chave pública. A chave privada fica com você.
              </span>
            </label>
          ) : (
            <p className="text-[10px] text-[var(--nite-status-warning)]">
              A configuração automática de SSH para VMs ainda não está disponível.
            </p>
          )}

          <label className="block space-y-1">
            <span className="text-[var(--nite-text-secondary)]">Nó Proxmox</span>
            <select
              value={node}
              onChange={(e) => setNode(e.target.value)}
              className="w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-3 py-2 font-mono"
            >
              {onlineNodes.map((n) => {
                const freeGib =
                  n.memory_total_bytes && n.memory_used_bytes != null
                    ? ((n.memory_total_bytes - n.memory_used_bytes) / 1024 ** 3).toFixed(1)
                    : "?";
                return (
                  <option key={n.name} value={n.name}>
                    {n.name} (~{freeGib} GiB livres)
                  </option>
                );
              })}
            </select>
          </label>

          <label className="block space-y-1">
            <span className="text-[var(--nite-text-secondary)]">Template real ({resourceType === "lxc" ? "vztmpl" : "iso"})</span>
            <select
              required
              value={template}
              onChange={(e) => setTemplate(e.target.value)}
              className="w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-3 py-2 font-mono text-[11px]"
            >
              {matchingTemplates.length === 0 ? (
                <option value="">Nenhum template encontrado em {node}</option>
              ) : (
                matchingTemplates.map((t) => (
                  <option key={t.volid} value={t.volid}>
                    {t.volid}
                  </option>
                ))
              )}
            </select>
          </label>

          <div className="grid grid-cols-2 gap-2">
            <label className="block space-y-1">
              <span className="text-[var(--nite-text-secondary)]">Storage</span>
              <select
                value={storagePool}
                onChange={(e) => setStoragePool(e.target.value)}
                className="w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-3 py-2 font-mono"
              >
                {(catalogQuery.data?.storage_pools ?? ["local-zfs"]).map((p) => (
                  <option key={p} value={p}>
                    {p}
                  </option>
                ))}
              </select>
            </label>
            <label className="block space-y-1">
              <span className="text-[var(--nite-text-secondary)]">Bridge</span>
              <select
                value={bridge}
                onChange={(e) => setBridge(e.target.value)}
                className="w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-3 py-2 font-mono"
              >
                {(matchingBridges.length ? matchingBridges : [{ iface: "vmbr0" }]).map((b) => (
                  <option key={b.iface} value={b.iface}>
                    {b.iface}
                  </option>
                ))}
              </select>
            </label>
          </div>

          <div className="grid grid-cols-3 gap-2">
            <label className="block space-y-1">
              <span className="text-[var(--nite-text-secondary)]">vCPU</span>
              <input type="number" min={1} max={16} value={cpuCores} onChange={(e) => setCpuCores(Number(e.target.value))} className="w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-2 py-2 font-mono" />
            </label>
            <label className="block space-y-1">
              <span className="text-[var(--nite-text-secondary)]">RAM MiB</span>
              <input type="number" min={128} step={128} value={memoryMib} onChange={(e) => setMemoryMib(Number(e.target.value))} className="w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-2 py-2 font-mono" />
            </label>
            <label className="block space-y-1">
              <span className="text-[var(--nite-text-secondary)]">Disco GiB</span>
              <input type="number" min={2} value={storageGib} onChange={(e) => setStorageGib(Number(e.target.value))} className="w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-2 py-2 font-mono" />
            </label>
          </div>

          <button
            type="submit"
            disabled={proposeMutation.isPending || !projectId || !template}
            className="nite-btn-primary w-full px-4 py-2 text-sm font-medium disabled:opacity-50"
          >
            {proposeMutation.isPending ? "Enviando..." : "Enviar para Aprovação"}
          </button>
        </form>

        <div className="nite-card overflow-hidden lg:col-span-2">
          <div className="flex items-center justify-between border-b border-[var(--nite-border-subtle)] px-5 py-3.5">
            <h2 className="flex items-center gap-2 font-heading text-sm font-semibold">
              <Boxes className="h-4 w-4 text-[var(--nite-brand-accent)]" />
              Recursos no Nightly
            </h2>
            <span className="font-mono text-xs text-[var(--nite-text-muted)]">
              {(resourcesQuery.data ?? []).length} registro(s)
            </span>
          </div>

          <div className="overflow-x-auto">
            <table className="w-full text-left text-xs">
              <thead className="border-b border-[var(--nite-border-subtle)] bg-white/[0.02] text-[var(--nite-text-muted)]">
                <tr>
                  <th className="px-4 py-2.5">VMID</th>
                  <th className="px-4 py-2.5">Nome / Tipo</th>
                  <th className="px-4 py-2.5">Nó / Pool</th>
                  <th className="px-4 py-2.5">Estado</th>
                  <th className="px-4 py-2.5">Ações (via Aprovação)</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-[var(--nite-border-subtle)]">
                {(resourcesQuery.data ?? []).length === 0 ? (
                  <tr>
                    <td colSpan={5} className="px-4 py-8 text-center text-[var(--nite-text-muted)]">
                      Nenhum recurso proposto ainda.
                    </td>
                  </tr>
                ) : (
                  (resourcesQuery.data ?? []).map((r) => {
                    const locked = ["pending_approval", "cancelled", "deleted"].includes(r.observed_state);
                    return (
                      <tr key={r.id}>
                        <td className="px-4 py-3 font-mono text-[var(--nite-brand-accent)]">{r.vmid ?? "—"}</td>
                        <td className="px-4 py-3">
                          <div className="font-medium text-[var(--nite-text-primary)]">{r.name}</div>
                          <div className="font-mono text-[10px] uppercase text-[var(--nite-text-muted)]">
                            {r.resource_type} · {r.cpu_cores} vCPU · {r.memory_mib} MiB · {r.storage_gib} GiB
                          </div>
                        </td>
                        <td className="px-4 py-3 font-mono text-[var(--nite-text-secondary)]">
                          {r.node} / {r.storage_pool}
                        </td>
                        <td className="px-4 py-3">
                          <span
                            className={`rounded px-2 py-0.5 font-mono text-[10px] uppercase ${
                              r.observed_state === "running"
                                ? "bg-[var(--nite-status-done)]/15 text-[var(--nite-status-done)]"
                                : r.observed_state === "pending_approval"
                                  ? "bg-[var(--nite-status-warning)]/15 text-[var(--nite-status-warning)]"
                                  : "bg-white/10 text-[var(--nite-text-secondary)]"
                            }`}
                          >
                            {r.observed_state}
                          </span>
                        </td>
                        <td className="px-4 py-3">
                          <div className="flex flex-wrap gap-1">
                            <button
                              disabled={locked}
                              onClick={() => actionMutation.mutate({ id: r.id, action: "start_resource" })}
                              title="Propor Iniciar"
                              className="nite-btn-ghost p-1.5 disabled:opacity-30"
                            >
                              <Play className="h-3.5 w-3.5" />
                            </button>
                            <button
                              disabled={locked}
                              onClick={() => actionMutation.mutate({ id: r.id, action: "shutdown_resource" })}
                              title="Propor Desligar"
                              className="nite-btn-ghost p-1.5 disabled:opacity-30"
                            >
                              <Power className="h-3.5 w-3.5" />
                            </button>
                            <button
                              disabled={locked}
                              onClick={() => actionMutation.mutate({ id: r.id, action: "restart_resource" })}
                              title="Propor Reiniciar"
                              className="nite-btn-ghost p-1.5 disabled:opacity-30"
                            >
                              <RotateCw className="h-3.5 w-3.5" />
                            </button>
                            <button
                              disabled={locked}
                              onClick={() => proposeResize(r)}
                              title="Propor redimensionamento"
                              className="nite-btn-ghost p-1.5 disabled:opacity-30"
                            >
                              <Scaling className="h-3.5 w-3.5" />
                            </button>
                            <button
                              disabled={locked}
                              onClick={() => actionMutation.mutate({ id: r.id, action: "delete_resource" })}
                              title="Propor Excluir"
                              className="nite-btn-ghost p-1.5 text-[var(--nite-status-error)] disabled:opacity-30"
                            >
                              <Trash2 className="h-3.5 w-3.5" />
                            </button>
                          </div>
                        </td>
                      </tr>
                    );
                  })
                )}
              </tbody>
            </table>
          </div>
        </div>
      </div>
    </AppShell>
  );
}
