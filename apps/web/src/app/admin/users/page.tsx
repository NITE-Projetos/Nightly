"use client";

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { AppShell } from "@/components/app-shell";
import { api, type UpdateQuotaRequest } from "@/lib/api-client";

type RoleChoice = "admin" | "user";

function UserQuotaEditor({ userId }: { userId: string }) {
  const qc = useQueryClient();
  const quotaQuery = useQuery({ queryKey: ["admin-user-quota", userId], queryFn: () => api.getUserQuotas(userId) });
  const [draft, setDraft] = useState<UpdateQuotaRequest | null>(null);
  const [message, setMessage] = useState<string | null>(null);
  useEffect(() => {
    const quota = quotaQuery.data;
    if (!quota) return;
    setDraft({
      max_cpu_cores: quota.limits.max_cpu_cores,
      max_memory_mib: quota.limits.max_memory_mib,
      max_storage_gib: quota.limits.max_storage_gib,
      max_vms: quota.limits.max_vms,
      max_lxcs: quota.limits.max_lxcs,
      warn_threshold_pct: quota.limits.warn_threshold_pct,
      critical_threshold_pct: quota.limits.critical_threshold_pct,
      note: quota.note,
    });
  }, [quotaQuery.data]);
  const save = useMutation({
    mutationFn: () => api.updateUserQuotas(userId, draft!),
    onSuccess: () => {
      setMessage("Cotas individuais atualizadas.");
      qc.invalidateQueries({ queryKey: ["admin-user-quota", userId] });
      qc.invalidateQueries({ queryKey: ["quotas"] });
      qc.invalidateQueries({ queryKey: ["audit"] });
    },
    onError: (error) => setMessage(error instanceof Error ? error.message : "Falha ao salvar cotas."),
  });
  if (quotaQuery.isLoading) return <p className="mt-3 text-xs">Carregando cotas...</p>;
  if (!draft) return <p className="mt-3 text-xs text-[var(--nite-status-error)]">Não foi possível carregar as cotas.</p>;
  const fields: { key: keyof Pick<UpdateQuotaRequest, "max_cpu_cores" | "max_memory_mib" | "max_storage_gib" | "max_vms" | "max_lxcs">; label: string }[] = [
    { key: "max_cpu_cores", label: "vCPU" },
    { key: "max_memory_mib", label: "RAM (MiB)" },
    { key: "max_storage_gib", label: "Disco (GiB)" },
    { key: "max_vms", label: "VMs" },
    { key: "max_lxcs", label: "LXCs" },
  ];
  return (
    <form className="mt-4 border-t border-[var(--nite-border-subtle)] pt-4" onSubmit={(event) => { event.preventDefault(); save.mutate(); }}>
      <p className="mb-3 text-xs text-[var(--nite-text-secondary)]">Limites individuais. O limite do tenant continua valendo para o total.</p>
      <div className="grid gap-3 sm:grid-cols-5">
        {fields.map(({ key, label }) => (
          <label key={key} className="text-xs">{label}
            <input type="number" min={0} value={draft[key]} onChange={(event) => setDraft((current) => current && ({ ...current, [key]: Number(event.target.value) }))} className="mt-1 w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-2 py-2 font-mono" />
          </label>
        ))}
      </div>
      <label className="mt-3 block text-xs">Observação
        <input value={draft.note} onChange={(event) => setDraft((current) => current && ({ ...current, note: event.target.value }))} className="mt-1 w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-2 py-2" />
      </label>
      <div className="mt-3 flex items-center gap-3">
        <button type="submit" disabled={save.isPending} className="nite-btn-primary px-3 py-2 text-xs disabled:opacity-50">Salvar cotas</button>
        {message && <span className="text-xs">{message}</span>}
      </div>
    </form>
  );
}

function ProjectAccessEditor({ userId }: { userId: string }) {
  const qc = useQueryClient();
  const projects = useQuery({ queryKey: ["projects"], queryFn: api.listProjects });
  const access = useQuery({ queryKey: ["admin-user-projects", userId], queryFn: () => api.listUserProjects(userId) });
  const [message, setMessage] = useState<string | null>(null);
  const update = useMutation({
    mutationFn: ({ projectId, grant }: { projectId: string; grant: boolean }) =>
      grant ? api.grantProjectAccess(projectId, userId) : api.revokeProjectAccess(projectId, userId),
    onSuccess: () => {
      setMessage("Acesso ao projeto atualizado.");
      qc.invalidateQueries({ queryKey: ["admin-user-projects", userId] });
      qc.invalidateQueries({ queryKey: ["audit"] });
    },
    onError: (error) => setMessage(error instanceof Error ? error.message : "Falha ao atualizar acesso."),
  });
  if (projects.isLoading || access.isLoading) return <p className="mt-3 text-xs">Carregando projetos...</p>;
  if (projects.isError || access.isError) return <p className="mt-3 text-xs text-[var(--nite-status-error)]">Não foi possível carregar os projetos.</p>;
  return (
    <div className="mt-4 border-t border-[var(--nite-border-subtle)] pt-4">
      <p className="mb-3 text-xs text-[var(--nite-text-secondary)]">Acesso aos projetos do tenant.</p>
      <div className="space-y-2">
        {(projects.data ?? []).map((project) => {
          const entry = access.data?.find((item) => item.project_id === project.id);
          const isOwner = entry?.is_owner ?? false;
          const granted = isOwner || (entry?.is_member ?? false);
          return <div key={project.id} className="flex items-center justify-between gap-3 rounded border border-[var(--nite-border-subtle)] px-3 py-2 text-xs">
            <span>{project.name} <span className="text-[var(--nite-text-muted)]">({project.slug})</span></span>
            {isOwner ? <span>Criador</span> : <button type="button" disabled={update.isPending} onClick={() => update.mutate({ projectId: project.id, grant: !granted })} className="nite-btn-ghost px-2 py-1 disabled:opacity-50">{granted ? "Revogar" : "Conceder"}</button>}
          </div>;
        })}
      </div>
      {message && <p className="mt-2 text-xs">{message}</p>}
    </div>
  );
}

export default function UsersPage() {
  const qc = useQueryClient();
  const meQuery = useQuery({ queryKey: ["me"], queryFn: api.me, retry: false });
  const isAdmin = meQuery.data?.role === "admin";
  const usersQuery = useQuery({
    queryKey: ["admin-users"],
    queryFn: api.listUsers,
    enabled: isAdmin,
  });
  const [draft, setDraft] = useState<Record<string, RoleChoice>>({});
  const [message, setMessage] = useState<string | null>(null);
  const [editingQuotaUser, setEditingQuotaUser] = useState<string | null>(null);
  const [editingProjectsUser, setEditingProjectsUser] = useState<string | null>(null);
  const updateRole = useMutation({
    mutationFn: ({ userId, role }: { userId: string; role: RoleChoice }) =>
      api.updateUserRole(userId, role),
    onSuccess: (user) => {
      setMessage(`Perfil de ${user.display_name} atualizado.`);
      qc.invalidateQueries({ queryKey: ["admin-users"] });
      qc.invalidateQueries({ queryKey: ["me"] });
      qc.invalidateQueries({ queryKey: ["audit"] });
    },
    onError: (error) => setMessage(error instanceof Error ? error.message : "Falha ao atualizar perfil."),
  });
  const updateStatus = useMutation({
    mutationFn: ({ userId, status }: { userId: string; status: "active" | "disabled" }) =>
      api.updateUserStatus(userId, status),
    onSuccess: (user) => {
      setMessage(`Acesso de ${user.display_name} ${user.status === "active" ? "reativado" : "desativado"}.`);
      qc.invalidateQueries({ queryKey: ["admin-users"] });
      qc.invalidateQueries({ queryKey: ["audit"] });
    },
    onError: (error) => setMessage(error instanceof Error ? error.message : "Falha ao atualizar acesso."),
  });

  if (meQuery.data && !isAdmin) {
    return <AppShell><p className="text-sm">Acesso restrito a administradores.</p></AppShell>;
  }

  return (
    <AppShell>
      <div className="mb-6">
        <p className="font-mono text-xs uppercase tracking-widest text-[var(--nite-brand-accent)]">Identidade</p>
        <h1 className="nite-metal-text font-heading text-3xl font-bold">Usuários e permissões</h1>
        <p className="mt-2 text-sm text-[var(--nite-text-secondary)]">
          Contas do tenant Microsoft da Unijorge aparecem após o primeiro acesso. Administradores podem gerenciar o cluster; usuários acessam seus projetos, recursos, cotas em leitura e IA.
        </p>
      </div>
      {message && <div className="nite-card mb-4 p-3 text-sm">{message}</div>}
      {usersQuery.isError && <div className="nite-card p-4 text-sm text-[var(--nite-status-error)]">Não foi possível carregar os usuários.</div>}
      <div className="space-y-3">
        {(usersQuery.data ?? []).map((user) => {
          const selected = draft[user.id] ?? (user.role as RoleChoice);
          return (
            <div key={user.id} className="nite-card p-4">
              <div className="flex flex-wrap items-center justify-between gap-4">
              <div>
                <div className="font-medium">{user.display_name}</div>
                <div className="text-xs text-[var(--nite-text-muted)]">{user.email}</div>
                <div className="mt-1 text-xs text-[var(--nite-text-muted)]">{user.status === "active" ? "Ativo" : "Desabilitado"}</div>
              </div>
              <div className="flex items-center gap-2">
                <label className="text-xs text-[var(--nite-text-secondary)]" htmlFor={`role-${user.id}`}>Perfil</label>
                <select
                  id={`role-${user.id}`}
                  value={selected}
                  onChange={(event) => setDraft((old) => ({ ...old, [user.id]: event.target.value as RoleChoice }))}
                  className="rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-3 py-2 text-sm"
                >
                  <option value="user">Usuário</option>
                  <option value="admin">Administrador</option>
                </select>
                <button
                  type="button"
                  disabled={selected === user.role || updateRole.isPending}
                  onClick={() => updateRole.mutate({ userId: user.id, role: selected })}
                  className="nite-btn-primary px-3 py-2 text-xs disabled:opacity-50"
                >
                  Salvar
                </button>
                <button
                  type="button"
                  disabled={updateStatus.isPending}
                  onClick={() => updateStatus.mutate({ userId: user.id, status: user.status === "active" ? "disabled" : "active" })}
                  className="nite-btn-ghost px-3 py-2 text-xs disabled:opacity-50"
                >
                  {user.status === "active" ? "Desativar" : "Reativar"}
                </button>
                <button type="button" onClick={() => setEditingQuotaUser((current) => current === user.id ? null : user.id)} className="nite-btn-ghost px-3 py-2 text-xs">
                  {editingQuotaUser === user.id ? "Fechar cotas" : "Cotas"}
                </button>
                <button type="button" onClick={() => setEditingProjectsUser((current) => current === user.id ? null : user.id)} className="nite-btn-ghost px-3 py-2 text-xs">
                  {editingProjectsUser === user.id ? "Fechar projetos" : "Projetos"}
                </button>
              </div>
              </div>
              {editingQuotaUser === user.id && <UserQuotaEditor userId={user.id} />}
              {editingProjectsUser === user.id && <ProjectAccessEditor userId={user.id} />}
            </div>
          );
        })}
      </div>
    </AppShell>
  );
}
