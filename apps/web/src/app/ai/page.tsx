"use client";

import { useMutation, useQuery } from "@tanstack/react-query";
import { Bot, Send, ShieldCheck, Plug } from "lucide-react";
import { useState } from "react";
import { AppShell } from "@/components/app-shell";
import { api, type AiChatResponse } from "@/lib/api-client";

function McpConnection() {
  const status = useQuery({ queryKey: ["mcp-pair-status"], queryFn: api.mcpPairStatus, retry: false });
  return (
    <section className="nite-card mb-4 space-y-3 p-4">
      <div className="flex items-center gap-2">
        <Plug className="h-4 w-4 text-[var(--nite-brand-accent)]" />
        <h2 className="font-medium">Conexão guiada para IA externa</h2>
      </div>
      <p className="text-xs text-[var(--nite-text-muted)]">
        Baixe o Superguia e entregue à sua IA. Ela configura o MCP local; você autoriza a conexão no navegador com sua conta institucional.
      </p>
      {status.isPending ? <p className="text-xs">Consultando disponibilidade...</p> :
        status.isError ? <p className="text-xs">Não foi possível consultar a conexão.</p> :
        !status.data?.enabled ? <p className="text-xs">Conexão guiada indisponível neste ambiente.</p> : (
          <>
            <div className="rounded border border-[var(--nite-border-subtle)] p-3 text-xs">
              <p className="font-medium">{status.data.cluster_access ? "Acesso administrativo disponível" : "Acesso aos projetos autorizados"}</p>
              <p className="mt-1 text-[var(--nite-text-muted)]">
                {status.data.cluster_access
                  ? "Você pode autorizar a leitura de todo o datacenter, incluindo VMs e containers sem projeto, com o escopo cluster_read."
                  : "A leitura fica restrita aos seus projetos próprios e compartilhados."}
                {status.data.proposals_enabled && (status.data.cluster_access
                  ? " Para propor operações de energia, autorize cluster_propose."
                  : " Você também pode autorizar propostas nos seus projetos.")}
                {status.data.proposals_enabled ? " Toda alteração exige sua aprovação no portal." : " Propostas de alteração estão desabilitadas neste ambiente."}
              </p>
            </div>
            <div className="flex flex-wrap gap-2">
              <a className="nite-btn-primary px-3 py-1.5 text-xs" href="/api/v1/mcp/pair/guide" download>Baixar Superguia (.md)</a>
              <a className="rounded border border-[var(--nite-border-subtle)] px-3 py-1.5 text-xs" href="/api/v1/mcp/pair/connections">Gerenciar conexões</a>
            </div>
          </>
        )}
    </section>
  );
}

export default function AiPage() {
  const [provider, setProvider] = useState("auto");
  const [input, setInput] = useState("");
  const [conversationId, setConversationId] = useState<string | undefined>(undefined);
  const [history, setHistory] = useState<
    Array<{ role: "user" | "assistant"; text: string; meta?: AiChatResponse }>
  >([]);

  const providersQuery = useQuery({
    queryKey: ["ai-providers"],
    queryFn: api.listAiProviders,
  });

  const chatMutation = useMutation({
    mutationFn: (message: string) =>
      api.aiChat({
        conversation_id: conversationId,
        provider,
        message,
      }),
    onSuccess: (res) => {
      setConversationId(res.conversation_id);
      setHistory((prev) => [
        ...prev,
        { role: "assistant", text: res.assistant_message, meta: res },
      ]);
    },
  });

  function handleSend(e: React.FormEvent) {
    e.preventDefault();
    const trimmed = input.trim();
    if (!trimmed || chatMutation.isPending) return;
    setHistory((prev) => [...prev, { role: "user", text: trimmed }]);
    setInput("");
    chatMutation.mutate(trimmed);
  }

  return (
    <AppShell>
      <div className="mb-5 flex flex-wrap items-start justify-between gap-4">
        <div>
          <p className="font-mono text-xs uppercase tracking-widest text-[var(--nite-brand-accent)]">
            Assistente Híbrido · Propostas com Aprovação Humana
          </p>
          <h1 className="nite-metal-text font-heading text-3xl font-bold">IA</h1>
        </div>
        <div className="flex items-center gap-2">
          <span className="flex items-center gap-1 rounded border border-[var(--nite-status-done)]/30 bg-[var(--nite-status-done)]/10 px-2.5 py-1 font-mono text-[11px] text-[var(--nite-status-done)]">
            <ShieldCheck className="h-3.5 w-3.5" /> Tools allowlisted + RBAC
          </span>
          <select
            value={provider}
            onChange={(e) => setProvider(e.target.value)}
            className="rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-3 py-1.5 text-xs"
          >
            <option value="auto">Auto / Híbrido</option>
            {(providersQuery.data ?? []).map((p) => (
              <option key={p.id} value={p.id}>
                {p.label} ({p.configured ? "pronto" : "sem chave"})
              </option>
            ))}
          </select>
        </div>
      </div>

      <McpConnection />

      <div className="mb-4 flex flex-wrap gap-2">
        {(providersQuery.data ?? []).map((p) => (
          <div
            key={p.id}
            className="nite-card flex items-center gap-2 px-3 py-1.5 font-mono text-[11px]"
          >
            <span
              className={`h-2 w-2 rounded-full ${
                p.configured ? "bg-[var(--nite-status-done)]" : "bg-[var(--nite-text-muted)]"
              }`}
            />
            <span>{p.label}</span>
            <span className="text-[var(--nite-text-muted)]">{p.model}</span>
          </div>
        ))}
      </div>

      <div className="nite-card flex h-[520px] flex-col overflow-hidden">
        <div className="flex-1 space-y-4 overflow-y-auto p-5">
          {history.length === 0 ? (
            <div className="flex h-full flex-col items-center justify-center text-center text-sm text-[var(--nite-text-muted)]">
              <Bot className="mb-3 h-8 w-8 text-[var(--nite-brand-accent)]" />
              <p>Pergunte sobre o estado dos nós, VMs/LXCs, projetos ou cotas do tenant NITE.</p>
              <p className="mt-1 text-xs">
                Todas as chamadas de ferramentas são validadas via JSON Schema e gravadas em auditoria.
              </p>
            </div>
          ) : (
            history.map((item, idx) => (
              <div
                key={idx}
                className={`rounded-lg p-3.5 text-sm ${
                  item.role === "user"
                    ? "ml-auto max-w-2xl border border-[var(--nite-brand-accent)]/30 bg-[var(--nite-brand-soft)]"
                    : "max-w-3xl border border-[var(--nite-border-subtle)] bg-white/[0.03]"
                }`}
              >
                <div className="whitespace-pre-wrap">{item.text}</div>
                {item.meta && (
                  <div className="mt-2 space-y-2 border-t border-[var(--nite-border-subtle)] pt-2 text-[11px] text-[var(--nite-text-muted)]">
                    <div className="font-mono">
                      provedor: {item.meta.provider_used} · modelo: {item.meta.model_used}
                    </div>
                    {item.meta.tool_calls.map((tc, tIdx) => (
                      <details key={tIdx} className="rounded border border-[var(--nite-border-subtle)] bg-[#09090a] p-2">
                        <summary className="cursor-pointer font-mono text-[var(--nite-brand-accent)]">
                          {tc.tool_name} · risco={tc.risk_level} · política={tc.policy_decision}
                        </summary>
                        <pre className="mt-2 overflow-x-auto text-[10px] text-[var(--nite-text-secondary)]">
                          {JSON.stringify(tc.result_summary, null, 2)}
                        </pre>
                      </details>
                    ))}
                  </div>
                )}
              </div>
            ))
          )}
        </div>

        <form
          onSubmit={handleSend}
          className="flex items-center gap-2 border-t border-[var(--nite-border-subtle)] bg-[#09090a] p-3"
        >
          <input
            value={input}
            onChange={(e) => setInput(e.target.value)}
            placeholder="Ex.: Qual o status atual dos nós do cluster?"
            className="flex-1 rounded border border-[var(--nite-border-subtle)] bg-white/[0.03] px-3 py-2 text-sm outline-none focus:border-[var(--nite-brand-accent)]"
          />
          <button
            type="submit"
            disabled={chatMutation.isPending}
            className="nite-btn-primary flex items-center gap-1.5 px-4 py-2 text-sm font-medium disabled:opacity-50"
          >
            <Send className="h-4 w-4" />
            <span>Enviar</span>
          </button>
        </form>
      </div>
    </AppShell>
  );
}
