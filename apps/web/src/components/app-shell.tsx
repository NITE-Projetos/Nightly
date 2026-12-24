"use client";

import Link from "next/link";
import { usePathname, useRouter } from "next/navigation";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Activity,
  Bot,
  Boxes,
  FolderKanban,
  Gauge,
  LogOut,
  Server,
  ShieldAlert,
  ShieldCheck,
} from "lucide-react";
import { useEffect } from "react";
import { api, ApiClientError } from "@/lib/api-client";

const NAV_ITEMS = [
  { href: "/", label: "Cluster", icon: Server },
  { href: "/projects", label: "Projetos", icon: FolderKanban },
  { href: "/resources", label: "Recursos", icon: Boxes },
  { href: "/approvals", label: "Aprovações", icon: ShieldAlert },
  { href: "/quotas", label: "Cotas", icon: Gauge },
  { href: "/ai", label: "IA Operacional", icon: Bot },
  { href: "/audit", label: "Tarefas & Auditoria", icon: Activity },
];

export function AppShell({ children }: { children: React.ReactNode }) {
  const pathname = usePathname();
  const router = useRouter();
  const qc = useQueryClient();

  const meQuery = useQuery({
    queryKey: ["me"],
    queryFn: api.me,
    retry: false,
  });

  const approvalsQuery = useQuery({
    queryKey: ["approvals"],
    queryFn: api.listApprovals,
    enabled: Boolean(meQuery.data),
    refetchInterval: 10_000,
  });

  const pendingCount = (approvalsQuery.data ?? []).filter((a) => a.status === "pending").length;

  useEffect(() => {
    if (meQuery.error instanceof ApiClientError && meQuery.error.status === 401) {
      router.replace("/login");
    }
  }, [meQuery.error, router]);

  async function handleLogout() {
    await api.logout();
    qc.clear();
    router.replace("/login");
  }

  if (meQuery.isLoading) {
    return (
      <div className="flex min-h-screen items-center justify-center text-sm text-[var(--nite-text-muted)]">
        Carregando Nightly...
      </div>
    );
  }

  if (!meQuery.data) {
    return null;
  }

  const me = meQuery.data;

  return (
    <div className="flex min-h-screen">
      <aside className="sticky top-0 flex h-screen w-64 shrink-0 flex-col border-r border-[var(--nite-border-subtle)] bg-[#0d111c]/80 backdrop-blur-md">
        <div className="border-b border-[var(--nite-border-subtle)] px-5 py-5">
          <div className="flex items-center gap-2.5">
            <div className="flex h-8 w-8 items-center justify-center rounded-md bg-[var(--nite-brand-primary)] font-heading text-sm font-bold text-white">
              N
            </div>
            <div>
              <div className="font-heading text-base font-semibold leading-tight text-[var(--nite-text-primary)]">
                Nightly
              </div>
              <div className="font-mono text-[11px] text-[var(--nite-brand-accent)]">
                nightly.nite.tec.br
              </div>
            </div>
          </div>
          <div className="mt-3 flex items-center gap-1.5 rounded border border-[var(--nite-border-subtle)] bg-[var(--nite-surface-subtle)] px-2.5 py-1 text-[11px] text-[var(--nite-status-done)]">
            <ShieldCheck className="h-3.5 w-3.5 shrink-0" />
            <span>Proxmox Read-Only (GET)</span>
          </div>
        </div>

        <nav className="flex-1 space-y-1 p-3">
          {NAV_ITEMS.map(({ href, label, icon: Icon }) => {
            const active = pathname === href;
            return (
              <Link
                key={href}
                href={href}
                className={`flex items-center gap-2.5 rounded-lg px-3 py-2 text-sm transition-colors ${
                  active
                    ? "border border-[var(--nite-border-strong)] bg-[var(--nite-brand-soft)] text-[var(--nite-text-primary)]"
                    : "border border-transparent text-[var(--nite-text-secondary)] hover:bg-[var(--nite-surface-subtle)] hover:text-[var(--nite-text-primary)]"
                }`}
              >
                <Icon
                  className={`h-4 w-4 ${
                    active ? "text-[var(--nite-brand-accent)]" : "text-[var(--nite-icon-muted)]"
                  }`}
                />
                <span className="flex-1">{label}</span>
                {href === "/approvals" && pendingCount > 0 && (
                  <span className="rounded bg-[var(--nite-status-warning)]/20 px-1.5 py-0.5 font-mono text-[10px] text-[var(--nite-status-warning)]">
                    {pendingCount}
                  </span>
                )}
              </Link>
            );
          })}
        </nav>

        <div className="border-t border-[var(--nite-border-subtle)] p-4">
          <div className="mb-3">
            <div className="truncate text-sm font-medium text-[var(--nite-text-primary)]">
              {me.display_name}
            </div>
            <div className="truncate text-xs text-[var(--nite-text-muted)]">{me.email}</div>
            <div className="mt-1.5 flex items-center gap-2">
              <span className="rounded bg-[var(--nite-brand-soft)] px-2 py-0.5 font-mono text-[10px] uppercase tracking-wide text-[var(--nite-brand-accent)]">
                {me.tenant_name}
              </span>
              <span className="rounded border border-[var(--nite-border-subtle)] px-2 py-0.5 font-mono text-[10px] text-[var(--nite-text-secondary)]">
                {me.role}
              </span>
            </div>
          </div>
          <button
            onClick={handleLogout}
            className="nite-btn-ghost flex w-full items-center justify-center gap-2 px-3 py-1.5 text-xs"
          >
            <LogOut className="h-3.5 w-3.5" />
            <span>Sair</span>
          </button>
        </div>
      </aside>

      <main className="min-w-0 flex-1 px-8 py-7">{children}</main>
    </div>
  );
}
