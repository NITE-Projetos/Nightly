"use client";

import { useQuery, useQueryClient } from "@tanstack/react-query";
import { TerminalSquare } from "lucide-react";
import { useRouter } from "next/navigation";
import { useState } from "react";
import { api } from "@/lib/api-client";

function MicrosoftIcon() {
  return (
    <svg aria-hidden="true" viewBox="0 0 23 23" className="h-4 w-4 shrink-0">
      <path fill="#f25022" d="M0 0h10v10H0z" />
      <path fill="#7fba00" d="M13 0h10v10H13z" />
      <path fill="#00a4ef" d="M0 13h10v10H0z" />
      <path fill="#ffb900" d="M13 13h10v10H13z" />
    </svg>
  );
}

export default function LoginPage() {
  const router = useRouter();
  const qc = useQueryClient();
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const cfgQuery = useQuery({
    queryKey: ["auth-config"],
    queryFn: api.authConfig,
  });

  async function handleDevLogin() {
    setBusy(true);
    setError(null);
    try {
      await api.devLogin();
      qc.clear();
      router.replace("/");
    } catch (err) {
      setError(err instanceof Error ? err.message : "Falha no login de desenvolvimento.");
    } finally {
      setBusy(false);
    }
  }

  const cfg = cfgQuery.data;

  return (
    <div className="flex min-h-screen items-center justify-center p-6">
      <div className="nite-card w-full max-w-md p-8">
        <div className="mb-6 flex items-center gap-3">
          <div className="flex h-10 w-10 items-center justify-center rounded-lg bg-[var(--nite-brand-primary)] font-heading text-lg font-bold text-white">
            N
          </div>
          <div>
            <p className="font-mono text-[11px] uppercase tracking-widest text-[var(--nite-brand-accent)]">
              NITE Platform
            </p>
            <h1 className="nite-metal-text font-heading text-2xl font-bold leading-tight">
              Nightly
            </h1>
          </div>
        </div>

        <p className="mb-6 text-sm text-[var(--nite-text-secondary)]">
          Painel interno de infraestrutura Proxmox, cotas, tarefas e assistente de IA sob políticas de segurança.
        </p>

        {error && (
          <div className="mb-4 rounded border border-[var(--nite-status-error)]/40 bg-[var(--nite-status-error)]/10 px-3 py-2 text-xs text-[var(--nite-status-error)]">
            {error}
          </div>
        )}

        <div className="space-y-3">
          <a
            href={cfg?.oidc_configured ? "/api/v1/auth/oidc/login" : undefined}
            aria-disabled={!cfg?.oidc_configured}
            className={`nite-btn-primary flex w-full items-center justify-center gap-2 px-4 py-2.5 text-sm font-medium ${
              !cfg?.oidc_configured ? "pointer-events-none opacity-50" : ""
            }`}
          >
            <MicrosoftIcon />
            <span>Entrar com Microsoft</span>
          </a>

          {!cfgQuery.isLoading && !cfg?.oidc_configured && (
            <p className="text-center text-xs text-[var(--nite-text-muted)]">
              Configure <code className="font-mono text-[var(--nite-text-secondary)]">ENTRA_TENANT_ID</code> e{" "}
              <code className="font-mono text-[var(--nite-text-secondary)]">ENTRA_CLIENT_ID</code> no{" "}
              <code className="font-mono text-[var(--nite-text-secondary)]">.env</code> para habilitar SSO Entra ID.
            </p>
          )}

          {cfg?.dev_login_enabled && (
            <div className="border-t border-[var(--nite-border-subtle)] pt-4">
              <button
                onClick={handleDevLogin}
                disabled={busy}
                className="nite-btn-ghost flex w-full items-center justify-center gap-2 px-4 py-2.5 text-sm font-medium"
              >
                <TerminalSquare className="h-4 w-4 text-[var(--nite-brand-accent)]" />
                <span>{busy ? "Entrando..." : "Entrar em Modo Dev (localhost — NITE Admin)"}</span>
              </button>
              <p className="mt-2 text-center text-[11px] text-[var(--nite-text-muted)]">
                Disponível exclusivamente em <code className="font-mono">APP_ENV=development</code> e loopback.
              </p>
            </div>
          )}
        </div>

      </div>
    </div>
  );
}
