"use client";

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { FolderKanban, Plus } from "lucide-react";
import { useState } from "react";
import { AppShell } from "@/components/app-shell";
import { api } from "@/lib/api-client";

export default function ProjectsPage() {
  const qc = useQueryClient();
  const [name, setName] = useState("");
  const [slug, setSlug] = useState("");
  const [description, setDescription] = useState("");
  const [error, setError] = useState<string | null>(null);

  const projectsQuery = useQuery({
    queryKey: ["projects"],
    queryFn: api.listProjects,
  });

  const createMutation = useMutation({
    mutationFn: () => api.createProject({ name, slug, description }),
    onSuccess: () => {
      setName("");
      setSlug("");
      setDescription("");
      setError(null);
      qc.invalidateQueries({ queryKey: ["projects"] });
      qc.invalidateQueries({ queryKey: ["audit"] });
    },
    onError: (err) => {
      setError(err instanceof Error ? err.message : "Erro ao criar projeto.");
    },
  });

  function handleNameChange(value: string) {
    setName(value);
    if (!slug || slug === slugify(name)) {
      setSlug(slugify(value));
    }
  }

  return (
    <AppShell>
      <div className="mb-6">
        <p className="font-mono text-xs uppercase tracking-widest text-[var(--nite-brand-accent)]">
          Multi-tenant · NITE
        </p>
        <h1 className="nite-metal-text font-heading text-3xl font-bold">Projetos</h1>
        <p className="mt-1 text-sm text-[var(--nite-text-secondary)]">
          Estrutura de ownership, isolamento e reservas de cotas por projeto.
        </p>
      </div>

      <div className="grid gap-6 lg:grid-cols-3">
        <form
          onSubmit={(e) => {
            e.preventDefault();
            createMutation.mutate();
          }}
          className="nite-card h-fit space-y-4 p-5"
        >
          <h2 className="flex items-center gap-2 font-heading text-base font-semibold">
            <Plus className="h-4 w-4 text-[var(--nite-brand-accent)]" />
            Novo Projeto
          </h2>

          {error && (
            <div className="rounded border border-[var(--nite-status-error)]/40 bg-[var(--nite-status-error)]/10 px-3 py-2 text-xs text-[var(--nite-status-error)]">
              {error}
            </div>
          )}

          <div className="space-y-1">
            <label className="text-xs text-[var(--nite-text-secondary)]">Nome</label>
            <input
              required
              value={name}
              onChange={(e) => handleNameChange(e.target.value)}
              placeholder="Ex.: Portal Interno"
              className="w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-3 py-2 text-sm outline-none focus:border-[var(--nite-brand-accent)]"
            />
          </div>

          <div className="space-y-1">
            <label className="text-xs text-[var(--nite-text-secondary)]">Slug</label>
            <input
              required
              value={slug}
              onChange={(e) => setSlug(e.target.value)}
              placeholder="portal-interno"
              className="w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-3 py-2 font-mono text-sm outline-none focus:border-[var(--nite-brand-accent)]"
            />
          </div>

          <div className="space-y-1">
            <label className="text-xs text-[var(--nite-text-secondary)]">Descrição</label>
            <textarea
              rows={3}
              value={description}
              onChange={(e) => setDescription(e.target.value)}
              placeholder="Contexto operacional do projeto..."
              className="w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-3 py-2 text-sm outline-none focus:border-[var(--nite-brand-accent)]"
            />
          </div>

          <button
            type="submit"
            disabled={createMutation.isPending}
            className="nite-btn-primary w-full px-4 py-2 text-sm font-medium disabled:opacity-60"
          >
            {createMutation.isPending ? "Criando..." : "Criar Projeto"}
          </button>
        </form>

        <div className="space-y-3 lg:col-span-2">
          {(projectsQuery.data ?? []).length === 0 ? (
            <div className="nite-card p-8 text-center text-sm text-[var(--nite-text-muted)]">
              Nenhum projeto cadastrado neste tenant ainda.
            </div>
          ) : (
            projectsQuery.data?.map((project) => (
              <div key={project.id} className="nite-card flex items-start justify-between gap-4 p-5">
                <div>
                  <div className="flex items-center gap-2">
                    <FolderKanban className="h-4 w-4 text-[var(--nite-brand-accent)]" />
                    <h3 className="font-heading text-base font-semibold">{project.name}</h3>
                    <span className="rounded bg-[var(--nite-brand-soft)] px-2 py-0.5 font-mono text-[11px] text-[var(--nite-brand-accent)]">
                      {project.slug}
                    </span>
                  </div>
                  {project.description && (
                    <p className="mt-1.5 text-sm text-[var(--nite-text-secondary)]">
                      {project.description}
                    </p>
                  )}
                  <div className="mt-2 font-mono text-[11px] text-[var(--nite-text-muted)]">
                    id: {project.id}
                  </div>
                </div>
                <span className="rounded bg-[var(--nite-status-done)]/15 px-2 py-0.5 font-mono text-[10px] uppercase text-[var(--nite-status-done)]">
                  {project.status}
                </span>
              </div>
            ))
          )}
        </div>
      </div>
    </AppShell>
  );
}

function slugify(value: string): string {
  return value
    .toLowerCase()
    .normalize("NFD")
    .replace(/[\u0300-\u036f]/g, "")
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
}
