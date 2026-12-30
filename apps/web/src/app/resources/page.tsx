"use client";

import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  Boxes,
  Check,
  CheckCircle2,
  Copy,
  Cpu,
  HardDrive,
  History,
  Loader2,
  MemoryStick,
  Network,
  Play,
  Plus,
  Power,
  RotateCw,
  Scaling,
  Search,
  Server,
  Terminal,
  Trash2,
  X,
} from "lucide-react";
import Link from "next/link";
import { useEffect, useMemo, useRef, useState } from "react";
import { AppShell } from "@/components/app-shell";
import {
  api,
  formatBytes,
  type ApprovalDto,
  type ManagedResourceDto,
  type TaskEventDto,
} from "@/lib/api-client";

const ACTION_LABELS: Record<string, string> = {
  create_lxc: "Criação de Container LXC",
  create_vm: "Criação de Máquina Virtual",
  start_resource: "Iniciar recurso",
  shutdown_resource: "Desligar recurso",
  restart_resource: "Reiniciar recurso",
  resize_resource: "Redimensionar recurso",
  delete_resource: "Excluir recurso",
  start_external_guest: "Iniciar recurso externo",
  shutdown_external_guest: "Desligar recurso externo",
  restart_external_guest: "Reiniciar recurso externo",
};

const STATE_META: Record<string, { label: string; dot: string; badge: string }> = {
  running: {
    label: "Em execução",
    dot: "bg-[var(--nite-status-done)]",
    badge: "bg-[var(--nite-status-done)]/15 text-[var(--nite-status-done)] border-[var(--nite-status-done)]/25",
  },
  stopped: {
    label: "Parado",
    dot: "bg-[var(--nite-text-muted)]",
    badge: "bg-white/[0.06] text-[var(--nite-text-secondary)] border-[var(--nite-border-subtle)]",
  },
  pending_approval: {
    label: "Aguardando confirmação",
    dot: "bg-[var(--nite-status-warning)]",
    badge: "bg-[var(--nite-status-warning)]/15 text-[var(--nite-status-warning)] border-[var(--nite-status-warning)]/25",
  },
  failed: {
    label: "Falha",
    dot: "bg-[var(--nite-status-error)]",
    badge: "bg-[var(--nite-status-error)]/15 text-[var(--nite-status-error)] border-[var(--nite-status-error)]/25",
  },
};

const PLAN_REQUIRED_ACTIONS = new Set([
  "create_lxc",
  "create_vm",
  "resize_resource",
  "delete_resource",
]);

function isPowerAction(action: string): boolean {
  return ["start_resource", "shutdown_resource", "restart_resource", "start_external_guest", "shutdown_external_guest", "restart_external_guest"].includes(action);
}

function cleanIp(raw?: string | null): string | null {
  if (!raw) return null;
  const trimmed = raw.trim();
  if (!trimmed || trimmed.toLowerCase() === "dhcp") return null;
  const ip = trimmed.split("/")[0].trim();
  return ip || null;
}

function handleDialogBackdropFallback(
  event: React.MouseEvent<HTMLDialogElement>,
  allowDismiss: boolean,
  onDismiss: () => void,
) {
  if (!allowDismiss) return;
  if (typeof HTMLDialogElement !== "undefined" && "closedBy" in HTMLDialogElement.prototype) {
    return;
  }
  const dialog = event.currentTarget;
  if (event.target !== dialog) return;
  const rect = dialog.getBoundingClientRect();
  const inside =
    rect.top <= event.clientY &&
    event.clientY <= rect.top + rect.height &&
    rect.left <= event.clientX &&
    event.clientX <= rect.left + rect.width;
  if (!inside) {
    onDismiss();
  }
}

export default function ResourcesPage() {
  const qc = useQueryClient();

  const projectsQuery = useQuery({ queryKey: ["projects"], queryFn: api.listProjects });
  const catalogQuery = useQuery({ queryKey: ["cluster-catalog"], queryFn: api.clusterCatalog });
  const overviewQuery = useQuery({
    queryKey: ["resources-live"],
    queryFn: api.listLiveResources,
    refetchInterval: 15_000,
  });
  const resourcesQuery = useQuery({
    queryKey: ["resources"],
    queryFn: api.listResources,
    refetchInterval: 8_000,
  });
  const approvalsQuery = useQuery({
    queryKey: ["approvals"],
    queryFn: api.listApprovals,
    refetchInterval: 10_000,
  });

  // Filters
  const [typeFilter, setTypeFilter] = useState<"all" | "lxc" | "vm">("all");
  const [projectFilter, setProjectFilter] = useState<string>("all");
  const [searchTerm, setSearchTerm] = useState("");

  // Subtle status banner
  const [toast, setToast] = useState<{ kind: "info" | "success" | "error"; text: string } | null>(
    null,
  );

  // Dialog refs
  const createDialogRef = useRef<HTMLDialogElement>(null);
  const resizeDialogRef = useRef<HTMLDialogElement>(null);
  const confirmDialogRef = useRef<HTMLDialogElement>(null);
  const connectDialogRef = useRef<HTMLDialogElement>(null);
  const activeEventSources = useRef<EventSource[]>([]);
  const activePollTimers = useRef<number[]>([]);

  // Create modal state
  const [createStep, setCreateStep] = useState<"form" | "confirm" | "creating" | "connect">("form");
  const [createdResourceInfo, setCreatedResourceInfo] = useState<{
    id: string;
    name: string;
    resourceType: "lxc" | "vm";
    vmid?: number | null;
    ipv4?: string | null;
    sshUsername?: string;
  } | null>(null);
  const [connectTarget, setConnectTarget] = useState<ManagedResourceDto | null>(null);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const [projectId, setProjectId] = useState("");
  const [resourceType, setResourceType] = useState<"lxc" | "vm">("lxc");
  const [hostname, setHostname] = useState("");
  const [sshPublicKey, setSshPublicKey] = useState("");
  const [sshUsername, setSshUsername] = useState("debian-template");
  const [node, setNode] = useState("datacenter01");
  const [template, setTemplate] = useState("");
  const [storagePool, setStoragePool] = useState("local-zfs");
  const [bridge, setBridge] = useState("vmbr0");
  const [cpuCores, setCpuCores] = useState(1);
  const [memoryMib, setMemoryMib] = useState(512);
  const [storageGib, setStorageGib] = useState(8);
  const [createError, setCreateError] = useState<string | null>(null);
  const [createAck, setCreateAck] = useState(false);

  // Resize modal state
  const [resizeTarget, setResizeTarget] = useState<ManagedResourceDto | null>(null);
  const [resizeStep, setResizeStep] = useState<"form" | "confirm">("form");
  const [resizeCpu, setResizeCpu] = useState(1);
  const [resizeMem, setResizeMem] = useState(512);
  const [resizeDisk, setResizeDisk] = useState(8);
  const [resizeError, setResizeError] = useState<string | null>(null);
  const [resizeAck, setResizeAck] = useState(false);

  // Action confirm modal state (power, delete, or external pending request)
  const [confirmTarget, setConfirmTarget] = useState<{
    kind: "power" | "delete" | "external";
    resource?: ManagedResourceDto;
    actionName: string;
    existingApproval?: ApprovalDto;
  } | null>(null);
  const [confirmError, setConfirmError] = useState<string | null>(null);
  const [confirmAck, setConfirmAck] = useState(false);

  // Shared plan validation state inside active modal
  const [pendingApproval, setPendingApproval] = useState<ApprovalDto | null>(null);
  const [planStatus, setPlanStatus] = useState<"idle" | "preparing" | "ready" | "error">("idle");
  const [planError, setPlanError] = useState<string | null>(null);
  const [modalBusy, setModalBusy] = useState(false);

  // Keep refs to avoid stale closures in dialog close/cancel events
  const pendingApprovalRef = useRef<ApprovalDto | null>(null);
  pendingApprovalRef.current = pendingApproval;
  const approvedInSessionRef = useRef(false);

  useEffect(() => {
    const sources = activeEventSources.current;
    const timers = activePollTimers.current;
    return () => {
      for (const es of sources) es.close();
      sources.length = 0;
      for (const id of timers) window.clearInterval(id);
      timers.length = 0;
    };
  }, []);

  function trackEventSource(es: EventSource) {
    activeEventSources.current.push(es);
  }

  function closeModalStreams() {
    for (const es of activeEventSources.current) es.close();
    activeEventSources.current = [];
    for (const id of activePollTimers.current) window.clearInterval(id);
    activePollTimers.current = [];
  }

  const onlineNodes = useMemo(
    () => (catalogQuery.data?.nodes ?? []).filter((n) => n.online),
    [catalogQuery.data?.nodes],
  );

  const matchingTemplates = useMemo(() => {
    const targetContent = resourceType === "lxc" ? "vztmpl" : "vm-template";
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
    } else if (!matchingTemplates.length && template) {
      setTemplate("");
    }
  }, [matchingTemplates, template]);

  useEffect(() => {
    if (resourceType !== "vm") return;
    const selected = matchingTemplates.find((t) => t.volid === template);
    const baseBytes = selected?.size_bytes;
    if (baseBytes) {
      setStorageGib((current) => Math.max(current, Math.ceil(baseBytes / 1024 ** 3)));
    }
  }, [resourceType, matchingTemplates, template]);

  useEffect(() => {
    if (matchingBridges.length && !matchingBridges.some((b) => b.iface === bridge)) {
      setBridge(matchingBridges[0].iface);
    }
  }, [matchingBridges, bridge]);

  const projectNames = useMemo(() => {
    const map = new Map<string, string>();
    for (const p of projectsQuery.data ?? []) {
      map.set(p.id, p.name);
    }
    return map;
  }, [projectsQuery.data]);

  const liveGuestsByVmid = useMemo(() => {
    const map = new Map<number, NonNullable<typeof overviewQuery.data>[number]>();
    for (const g of overviewQuery.data ?? []) {
      map.set(g.vmid, g);
    }
    return map;
  }, [overviewQuery.data]);

  const pendingByResourceId = useMemo(() => {
    const map = new Map<string, ApprovalDto>();
    for (const a of approvalsQuery.data ?? []) {
      if (a.status === "pending" && a.resource_id && !map.has(a.resource_id)) {
        map.set(a.resource_id, a);
      }
    }
    return map;
  }, [approvalsQuery.data]);

  const activeResources = useMemo(
    () =>
      (resourcesQuery.data ?? []).filter(
        (r) =>
          !["cancelled", "deleted"].includes(r.observed_state) &&
          !(r.observed_state === "failed" && r.vmid == null),
      ),
    [resourcesQuery.data],
  );

  const filteredResources = useMemo(() => {
    const q = searchTerm.trim().toLowerCase();
    return activeResources.filter((r) => {
      if (typeFilter !== "all" && r.resource_type !== typeFilter) return false;
      if (projectFilter !== "all" && r.project_id !== projectFilter) return false;
      if (!q) return true;
      return (
        r.name.toLowerCase().includes(q) ||
        String(r.vmid ?? "").includes(q) ||
        (r.node ?? "").toLowerCase().includes(q) ||
        (projectNames.get(r.project_id) ?? "").toLowerCase().includes(q)
      );
    });
  }, [activeResources, typeFilter, projectFilter, searchTerm, projectNames]);

  const kpis = useMemo(() => {
    let lxcCount = 0;
    let vmCount = 0;
    let runningCount = 0;
    let totalCpu = 0;
    let totalMemMib = 0;
    let totalDiskGib = 0;
    for (const r of activeResources) {
      if (r.resource_type === "lxc") lxcCount += 1;
      if (r.resource_type === "vm") vmCount += 1;
      const liveStatus = r.vmid != null ? liveGuestsByVmid.get(r.vmid)?.status : undefined;
      if ((liveStatus ?? r.observed_state) === "running") runningCount += 1;
      totalCpu += r.cpu_cores;
      totalMemMib += r.memory_mib;
      totalDiskGib += r.storage_gib;
    }
    return {
      total: activeResources.length,
      runningCount,
      lxcCount,
      vmCount,
      totalCpu,
      totalMemGib: totalMemMib / 1024,
      totalDiskGib,
    };
  }, [activeResources, liveGuestsByVmid]);

  function refreshAll() {
    qc.invalidateQueries({ queryKey: ["resources"] });
    qc.invalidateQueries({ queryKey: ["approvals"] });
    qc.invalidateQueries({ queryKey: ["quotas"] });
    qc.invalidateQueries({ queryKey: ["tasks"] });
    qc.invalidateQueries({ queryKey: ["cluster-overview"] });
  }

  function watchExecutionTask(taskId: string, label: string) {
    setToast({ kind: "info", text: `${label}: executando em segundo plano...` });
    const es = new EventSource(`/api/v1/tasks/${taskId}/events`, { withCredentials: true });
    es.addEventListener("task_events", (ev) => {
      const events = JSON.parse((ev as MessageEvent).data) as TaskEventDto[];
      if (!events.length) return;
      const last = events[events.length - 1];
      if (last.status === "succeeded") {
        es.close();
        setToast({ kind: "success", text: `${label} concluído.` });
        refreshAll();
      } else if (last.status === "failed" || last.status === "cancelled") {
        es.close();
        setToast({
          kind: "error",
          text: `${label} falhou. Consulte o Histórico para ver detalhes.`,
        });
        refreshAll();
      }
    });
    es.onerror = () => {
      es.close();
      refreshAll();
    };
  }

  async function waitForPlan(approvalId: string, taskId: string) {
    setPlanStatus("preparing");
    setPlanError(null);

    const resolveApproval = async () => {
      const list = await api.listApprovals();
      const updated = list.find((a) => a.id === approvalId);
      if (updated && updated.plan_task_id === taskId && updated.plan_output) {
        setPendingApproval(updated);
        setPlanStatus("ready");
        return true;
      }
      return false;
    };

    const es = new EventSource(`/api/v1/tasks/${taskId}/events`, { withCredentials: true });
    trackEventSource(es);

    const poll = window.setInterval(() => {
      resolveApproval()
        .then((done) => {
          if (done) {
            window.clearInterval(poll);
            es.close();
          }
        })
        .catch(() => {
          /* ignore transient poll errors */
        });
    }, 2_000);
    activePollTimers.current.push(poll);

    es.addEventListener("task_events", (ev) => {
      const events = JSON.parse((ev as MessageEvent).data) as TaskEventDto[];
      if (!events.length) return;
      const last = events[events.length - 1];
      if (last.status === "succeeded") {
        window.clearInterval(poll);
        es.close();
        resolveApproval().catch((err) => {
          setPlanStatus("error");
          setPlanError(err instanceof Error ? err.message : "Erro ao carregar validação.");
        });
      } else if (last.status === "failed" || last.status === "cancelled") {
        window.clearInterval(poll);
        es.close();
        setPlanStatus("error");
        setPlanError(last.message || "Falha ao validar a alteração.");
      }
    });
    es.onerror = () => {
      es.close();
      resolveApproval()
        .then((done) => {
          if (done) window.clearInterval(poll);
        })
        .catch(() => {
          /* keep polling fallback alive */
        });
    };
  }

  async function releaseUnconfirmedApproval(approval: ApprovalDto | null, isExternal = false) {
    if (!approval || approvedInSessionRef.current || isExternal) return;
    try {
      await api.rejectApproval(approval.id, "Cancelado no modal");
      refreshAll();
    } catch {
      /* already resolved or expired */
    }
  }

  function resetModalState() {
    closeModalStreams();
    setPendingApproval(null);
    setPlanStatus("idle");
    setPlanError(null);
    setModalBusy(false);
    setCreateError(null);
    setResizeError(null);
    setConfirmError(null);
    setCreateAck(false);
    setResizeAck(false);
    setConfirmAck(false);
    approvedInSessionRef.current = false;
  }

  function copyText(key: string, value: string) {
    if (typeof navigator !== "undefined" && navigator.clipboard) {
      void navigator.clipboard.writeText(value);
      setCopiedKey(key);
      window.setTimeout(() => {
        setCopiedKey((prev) => (prev === key ? null : prev));
      }, 1800);
    }
  }

  function openConnectModal(resource: ManagedResourceDto) {
    setConnectTarget(resource);
    setCopiedKey(null);
    connectDialogRef.current?.showModal();
  }

  function closeConnectModal() {
    connectDialogRef.current?.close();
    setConnectTarget(null);
    setCopiedKey(null);
  }

  async function pollCreatedResourceIp(resourceId: string) {
    for (let attempt = 0; attempt < 6; attempt += 1) {
      try {
        const list = await api.listResources();
        const found = list.find((r) => r.id === resourceId);
        if (found) {
          const ip = cleanIp(found.ipv4_address);
          setCreatedResourceInfo((prev) =>
            prev && prev.id === resourceId
              ? { ...prev, vmid: found.vmid, ipv4: ip ?? prev.ipv4 }
              : prev,
          );
          if (ip) {
            refreshAll();
            return;
          }
        }
      } catch {
        /* ignore transient fetch failure */
      }
      await new Promise((resolve) => window.setTimeout(resolve, 2000));
    }
    refreshAll();
  }

  // --- Create Resource Modal ---
  function openCreateModal() {
    resetModalState();
    setCreatedResourceInfo(null);
    setCreateStep("form");
    createDialogRef.current?.showModal();
  }

  async function cancelCreateModal() {
    const approval = pendingApprovalRef.current;
    closeModalStreams();
    createDialogRef.current?.close();
    if (createStep !== "creating" && createStep !== "connect") {
      await releaseUnconfirmedApproval(approval, false);
    }
    resetModalState();
    setCreatedResourceInfo(null);
    setCreateStep("form");
  }

  const startCreatePlanMutation = useMutation({
    mutationFn: async () => {
      const res = await api.proposeResource(projectId, {
        resource_type: resourceType,
        hostname: hostname.trim().toLowerCase(),
        node,
        template,
        storage_pool: storagePool,
        bridge,
        ssh_public_key: sshPublicKey.trim(),
        ssh_username: resourceType === "vm" ? sshUsername.trim() : undefined,
        cpu_cores: Number(cpuCores),
        memory_mib: Number(memoryMib),
        storage_gib: Number(storageGib),
      });
      const planTask = await api.planApproval(res.approval.id);
      return { approval: res.approval, planTask };
    },
    onSuccess: ({ approval, planTask }) => {
      setCreateError(null);
      setCreateAck(false);
      setPendingApproval(approval);
      setCreateStep("confirm");
      refreshAll();
      void waitForPlan(approval.id, planTask.id);
    },
    onError: (err) => {
      setCreateError(err instanceof Error ? err.message : "Erro ao preparar criação do recurso.");
    },
  });

  async function handleConfirmCreate() {
    if (!pendingApproval?.plan_task_id || planStatus !== "ready" || !createAck) return;
    setModalBusy(true);
    setCreateError(null);
    try {
      const res = await api.approveApproval(
        pendingApproval.id,
        "Confirmado no modal de criação",
        pendingApproval.plan_task_id,
      );
      approvedInSessionRef.current = true;
      const createdName = hostname.trim().toLowerCase() || resourceType.toUpperCase();
      const createdType = resourceType;
      const createdId = pendingApproval.resource_id ?? "";
      const createdVmid = (pendingApproval.normalized_params as Record<string, unknown> | undefined)
        ?.vmid;
      setHostname("");
      setSshPublicKey("");
      setCreatedResourceInfo({
        id: createdId,
        name: createdName,
        resourceType: createdType,
        vmid: typeof createdVmid === "number" ? createdVmid : null,
        ipv4: null,
        sshUsername: createdType === "vm" ? sshUsername.trim() : undefined,
      });
      setCreateStep("creating");
      setModalBusy(false);
      refreshAll();

      const es = new EventSource(`/api/v1/tasks/${res.task.id}/events`, { withCredentials: true });
      trackEventSource(es);
      es.addEventListener("task_events", (ev) => {
        const events = JSON.parse((ev as MessageEvent).data) as TaskEventDto[];
        if (!events.length) return;
        const last = events[events.length - 1];
        if (last.status === "succeeded") {
          es.close();
          refreshAll();
          setCreateStep("connect");
          if (createdId) {
            void pollCreatedResourceIp(createdId);
          }
        } else if (last.status === "failed" || last.status === "cancelled") {
          es.close();
          refreshAll();
          setCreateStep("connect");
          setCreateError(
            "Não foi possível concluir a criação. Consulte o Histórico para ver os detalhes.",
          );
        }
      });
      es.onerror = () => {
        es.close();
        refreshAll();
        if (createdId) {
          void pollCreatedResourceIp(createdId);
        }
      };
    } catch (err) {
      setCreateError(err instanceof Error ? err.message : "Erro ao confirmar criação.");
      setModalBusy(false);
    }
  }

  // --- Resize Modal ---
  function openResizeModal(resource: ManagedResourceDto) {
    resetModalState();
    setResizeTarget(resource);
    setResizeCpu(resource.cpu_cores);
    setResizeMem(resource.memory_mib);
    setResizeDisk(resource.storage_gib);
    setResizeStep("form");
    resizeDialogRef.current?.showModal();
  }

  async function cancelResizeModal() {
    const approval = pendingApprovalRef.current;
    closeModalStreams();
    resizeDialogRef.current?.close();
    await releaseUnconfirmedApproval(approval, false);
    resetModalState();
    setResizeTarget(null);
    setResizeStep("form");
  }

  const startResizePlanMutation = useMutation({
    mutationFn: async () => {
      if (!resizeTarget) throw new Error("Nenhum recurso selecionado.");
      const c = Number(resizeCpu);
      const m = Number(resizeMem);
      const d = Number(resizeDisk);
      if (![c, m, d].every(Number.isSafeInteger) || c < 1 || m < 128 || d < resizeTarget.storage_gib) {
        throw new Error("Informe vCPU (>= 1), RAM (>= 128 MiB) e disco igual ou maior que o atual.");
      }
      const approval = await api.proposeResourceAction(resizeTarget.id, {
        action: "resize_resource",
        cpu_cores: c,
        memory_mib: m,
        storage_gib: d,
      });
      const planTask = await api.planApproval(approval.id);
      return { approval, planTask };
    },
    onSuccess: ({ approval, planTask }) => {
      setResizeError(null);
      setResizeAck(false);
      setPendingApproval(approval);
      setResizeStep("confirm");
      refreshAll();
      void waitForPlan(approval.id, planTask.id);
    },
    onError: (err) => {
      setResizeError(err instanceof Error ? err.message : "Erro ao preparar redimensionamento.");
    },
  });

  async function handleConfirmResize() {
    if (!pendingApproval?.plan_task_id || planStatus !== "ready" || !resizeAck) return;
    setModalBusy(true);
    setResizeError(null);
    try {
      const res = await api.approveApproval(
        pendingApproval.id,
        "Confirmado no modal de redimensionamento",
        pendingApproval.plan_task_id,
      );
      approvedInSessionRef.current = true;
      const label = `Redimensionamento de ${resizeTarget?.name ?? "recurso"}`;
      resizeDialogRef.current?.close();
      resetModalState();
      setResizeTarget(null);
      setResizeStep("form");
      refreshAll();
      watchExecutionTask(res.task.id, label);
    } catch (err) {
      setResizeError(err instanceof Error ? err.message : "Erro ao confirmar redimensionamento.");
    } finally {
      setModalBusy(false);
    }
  }

  // --- Action Confirm Modal (Power, Delete, External pending request) ---
  function openPowerModal(resource: ManagedResourceDto, actionName: string) {
    resetModalState();
    setConfirmTarget({ kind: "power", resource, actionName });
    confirmDialogRef.current?.showModal();
  }

  async function openDeleteModal(resource: ManagedResourceDto) {
    resetModalState();
    setConfirmTarget({ kind: "delete", resource, actionName: "delete_resource" });
    confirmDialogRef.current?.showModal();
    setPlanStatus("preparing");
    try {
      const approval = await api.proposeResourceAction(resource.id, { action: "delete_resource" });
      const planTask = await api.planApproval(approval.id);
      setPendingApproval(approval);
      refreshAll();
      void waitForPlan(approval.id, planTask.id);
    } catch (err) {
      setPlanStatus("error");
      setConfirmError(err instanceof Error ? err.message : "Erro ao preparar exclusão.");
    }
  }

  async function openExternalPendingModal(approval: ApprovalDto, resource?: ManagedResourceDto) {
    resetModalState();
    setPendingApproval(approval);
    setConfirmTarget({
      kind: "external",
      resource,
      actionName: approval.action_name,
      existingApproval: approval,
    });
    confirmDialogRef.current?.showModal();

    if (PLAN_REQUIRED_ACTIONS.has(approval.action_name)) {
      if (approval.plan_task_id && approval.plan_output) {
        setPlanStatus("ready");
      } else {
        setPlanStatus("preparing");
        try {
          const planTask = await api.planApproval(approval.id);
          void waitForPlan(approval.id, planTask.id);
        } catch (err) {
          setPlanStatus("error");
          setPlanError(err instanceof Error ? err.message : "Erro ao validar alteração.");
        }
      }
    } else {
      setPlanStatus("ready");
    }
  }

  async function cancelConfirmModal() {
    const isExternal = confirmTarget?.kind === "external";
    const approval = pendingApprovalRef.current;
    closeModalStreams();
    confirmDialogRef.current?.close();
    await releaseUnconfirmedApproval(approval, isExternal);
    resetModalState();
    setConfirmTarget(null);
  }

  async function rejectExternalPending() {
    if (!confirmTarget?.existingApproval) return;
    setModalBusy(true);
    setConfirmError(null);
    try {
      await api.rejectApproval(confirmTarget.existingApproval.id, "Cancelado pelo usuário");
      approvedInSessionRef.current = true;
      confirmDialogRef.current?.close();
      resetModalState();
      setConfirmTarget(null);
      refreshAll();
      setToast({ kind: "info", text: "Solicitação cancelada." });
    } catch (err) {
      setConfirmError(err instanceof Error ? err.message : "Erro ao cancelar solicitação.");
    } finally {
      setModalBusy(false);
    }
  }

  async function handleConfirmAction() {
    if (!confirmTarget) return;
    setModalBusy(true);
    setConfirmError(null);
    try {
      if (confirmTarget.kind === "power" && confirmTarget.resource) {
        const approval = await api.proposeResourceAction(confirmTarget.resource.id, {
          action: confirmTarget.actionName,
        });
        const res = await api.approveApproval(
          approval.id,
          "Confirmado via painel de Recursos",
          null,
        );
        approvedInSessionRef.current = true;
        const label = `${ACTION_LABELS[confirmTarget.actionName] ?? confirmTarget.actionName} (${confirmTarget.resource.name})`;
        confirmDialogRef.current?.close();
        resetModalState();
        setConfirmTarget(null);
        refreshAll();
        watchExecutionTask(res.task.id, label);
      } else if (
        (confirmTarget.kind === "delete" || confirmTarget.kind === "external") &&
        pendingApproval
      ) {
        const needsPlan = PLAN_REQUIRED_ACTIONS.has(pendingApproval.action_name);
        if (needsPlan && (!pendingApproval.plan_task_id || planStatus !== "ready")) {
          return;
        }
        const res = await api.approveApproval(
          pendingApproval.id,
          "Confirmado via painel de Recursos",
          needsPlan ? pendingApproval.plan_task_id : null,
        );
        approvedInSessionRef.current = true;
        const label = `${ACTION_LABELS[pendingApproval.action_name] ?? pendingApproval.action_name}${confirmTarget.resource ? ` (${confirmTarget.resource.name})` : ""}`;
        confirmDialogRef.current?.close();
        resetModalState();
        setConfirmTarget(null);
        refreshAll();
        watchExecutionTask(res.task.id, label);
      }
    } catch (err) {
      setConfirmError(err instanceof Error ? err.message : "Erro ao confirmar alteração.");
    } finally {
      setModalBusy(false);
    }
  }

  return (
    <AppShell>
      <div className="mb-6 flex flex-wrap items-start justify-between gap-4">
        <div>
          <p className="font-mono text-xs uppercase tracking-widest text-[var(--nite-brand-accent)]">
            Compute · LXC & VMs
          </p>
          <h1 className="nite-metal-text font-heading text-3xl font-bold">Recursos</h1>
          <p className="mt-1 text-sm text-[var(--nite-text-secondary)]">
            Gerencie suas VMs e containers LXC criados no Proxmox.
          </p>
        </div>

        <div className="flex flex-wrap items-center gap-2.5">
          <Link
            href="/audit"
            className="nite-btn-ghost flex items-center gap-2 px-3.5 py-2 text-xs text-[var(--nite-text-secondary)]"
          >
            <History className="h-3.5 w-3.5" />
            Histórico de ações
          </Link>
          <button
            type="button"
            onClick={openCreateModal}
            className="nite-btn-primary flex items-center gap-2 px-4 py-2 text-sm font-medium"
          >
            <Plus className="h-4 w-4" />
            Criar recurso
          </button>
        </div>
      </div>

      {toast && (
        <div
          className={`nite-card mb-5 flex items-center justify-between gap-3 px-4 py-2.5 text-xs ${
            toast.kind === "success"
              ? "border-[var(--nite-status-done)]/30 bg-[var(--nite-status-done)]/10 text-[var(--nite-status-done)]"
              : toast.kind === "error"
                ? "border-[var(--nite-status-error)]/40 bg-[var(--nite-status-error)]/10 text-[var(--nite-status-error)]"
                : "border-[var(--nite-brand-accent)]/30 bg-[var(--nite-brand-soft)] text-[var(--nite-brand-accent)]"
          }`}
        >
          <span>{toast.text}</span>
          <button
            type="button"
            onClick={() => setToast(null)}
            className="rounded p-0.5 hover:bg-white/10"
            aria-label="Fechar aviso"
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      )}

      {!!approvalsQuery.data?.some(a => a.status === "pending" && ["start_external_guest", "shutdown_external_guest", "restart_external_guest"].includes(a.action_name)) && (
        <section className="nite-card mb-5 space-y-3 p-4">
          <h2 className="font-medium">Propostas para recursos fora de projetos</h2>
          <p className="text-xs text-[var(--nite-text-muted)]">Revise o alvo e o impacto antes de aprovar. Desligar serviços de infraestrutura pode interromper o Nightly e outras aplicações.</p>
          {approvalsQuery.data.filter(a => a.status === "pending" && ["start_external_guest", "shutdown_external_guest", "restart_external_guest"].includes(a.action_name)).map(a => (
            <div key={a.id} className="flex flex-wrap items-center justify-between gap-2 border-t border-[var(--nite-border-subtle)] pt-3">
              <div className="text-sm"><p>{a.summary}</p><p className="text-xs text-[var(--nite-text-muted)]">Expira em {new Date(a.expires_at).toLocaleString("pt-BR")}</p></div>
              <button type="button" className="nite-btn-primary px-3 py-1.5 text-xs" onClick={() => openExternalPendingModal(a)}>Revisar proposta</button>
            </div>
          ))}
        </section>
      )}
      {/* KPI Strip */}
      <section className="mb-6 grid gap-3 sm:grid-cols-2 xl:grid-cols-4">
        <div className="nite-card px-4 py-3.5">
          <div className="flex items-center justify-between text-xs text-[var(--nite-text-muted)]">
            <span>Recursos criados</span>
            <Boxes className="h-4 w-4 text-[var(--nite-brand-accent)]" />
          </div>
          <div className="mt-1.5 flex items-baseline gap-2">
            <span className="font-heading text-2xl font-bold text-[var(--nite-text-primary)]">
              {kpis.total}
            </span>
            <span className="font-mono text-[11px] text-[var(--nite-status-done)]">
              {kpis.runningCount} ativos
            </span>
          </div>
        </div>

        <div className="nite-card px-4 py-3.5">
          <div className="flex items-center justify-between text-xs text-[var(--nite-text-muted)]">
            <span>Containers LXC</span>
            <Server className="h-4 w-4 text-[var(--nite-brand-accent)]" />
          </div>
          <div className="mt-1.5 font-heading text-2xl font-bold text-[var(--nite-text-primary)]">
            {kpis.lxcCount}
          </div>
        </div>

        <div className="nite-card px-4 py-3.5">
          <div className="flex items-center justify-between text-xs text-[var(--nite-text-muted)]">
            <span>Máquinas Virtuais</span>
            <Server className="h-4 w-4 text-[var(--nite-status-validated)]" />
          </div>
          <div className="mt-1.5 font-heading text-2xl font-bold text-[var(--nite-text-primary)]">
            {kpis.vmCount}
          </div>
        </div>

        <div className="nite-card px-4 py-3.5">
          <div className="flex items-center justify-between text-xs text-[var(--nite-text-muted)]">
            <span>Capacidade alocada</span>
            <Cpu className="h-4 w-4 text-[var(--nite-brand-primary)]" />
          </div>
          <div className="mt-2 font-mono text-sm font-medium text-[var(--nite-text-primary)]">
            {kpis.totalCpu} vCPU · {kpis.totalMemGib.toFixed(1)} GiB · {kpis.totalDiskGib} GiB
          </div>
        </div>
      </section>

      {/* Filter Bar */}
      <section className="mb-5 flex flex-wrap items-center gap-3">
        <div className="inline-flex rounded-lg border border-[var(--nite-border-subtle)] bg-[#09090a] p-1 text-xs">
          {(
            [
              { id: "all", label: "Todos" },
              { id: "lxc", label: "LXC" },
              { id: "vm", label: "VM" },
            ] as const
          ).map((opt) => (
            <button
              key={opt.id}
              type="button"
              onClick={() => setTypeFilter(opt.id)}
              className={`rounded-md px-3 py-1 font-mono transition-colors ${
                typeFilter === opt.id
                  ? "bg-[var(--nite-brand-soft)] text-[var(--nite-brand-accent)]"
                  : "text-[var(--nite-text-secondary)] hover:text-[var(--nite-text-primary)]"
              }`}
            >
              {opt.label}
            </button>
          ))}
        </div>

        <select
          aria-label="Filtrar por projeto"
          value={projectFilter}
          onChange={(e) => setProjectFilter(e.target.value)}
          className="rounded-lg border border-[var(--nite-border-subtle)] bg-[#09090a] px-3 py-1.5 text-xs text-[var(--nite-text-primary)]"
        >
          <option value="all">Todos os projetos</option>
          {(projectsQuery.data ?? []).map((p) => (
            <option key={p.id} value={p.id}>
              {p.name}
            </option>
          ))}
        </select>

        <div className="relative min-w-[220px] flex-1 max-w-sm">
          <Search className="pointer-events-none absolute left-3 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-[var(--nite-text-muted)]" />
          <input
            type="search"
            value={searchTerm}
            onChange={(e) => setSearchTerm(e.target.value)}
            placeholder="Buscar por nome, VMID ou nó..."
            className="w-full rounded-lg border border-[var(--nite-border-subtle)] bg-[#09090a] py-1.5 pl-9 pr-3 text-xs text-[var(--nite-text-primary)] outline-none focus:border-[var(--nite-brand-accent)]"
          />
        </div>
      </section>

      {/* Created VMs & LXCs Card Grid */}
      {resourcesQuery.isLoading ? (
        <div className="nite-card flex items-center justify-center gap-2 p-12 text-sm text-[var(--nite-text-muted)]">
          <Loader2 className="h-4 w-4 animate-spin" />
          Carregando recursos...
        </div>
      ) : filteredResources.length === 0 ? (
        <div className="nite-card flex flex-col items-center justify-center px-6 py-14 text-center">
          <Boxes className="mb-3 h-10 w-10 text-[var(--nite-brand-accent)]/70" />
          <h2 className="font-heading text-lg font-semibold text-[var(--nite-text-primary)]">
            {activeResources.length === 0
              ? "Nenhuma VM ou LXC criado ainda"
              : "Nenhum recurso corresponde ao filtro"}
          </h2>
          <p className="mt-1 max-w-md text-sm text-[var(--nite-text-muted)]">
            {activeResources.length === 0
              ? "Crie seu primeiro container LXC ou máquina virtual diretamente pelo botão acima."
              : "Ajuste o filtro de tipo, projeto ou termo de busca."}
          </p>
          {activeResources.length === 0 && (
            <button
              type="button"
              onClick={openCreateModal}
              className="nite-btn-primary mt-5 flex items-center gap-2 px-4 py-2 text-sm font-medium"
            >
              <Plus className="h-4 w-4" />
              Criar recurso
            </button>
          )}
        </div>
      ) : (
        <section className="grid gap-4 md:grid-cols-2 xl:grid-cols-3">
          {filteredResources.map((r) => {
            const live = r.vmid != null ? liveGuestsByVmid.get(r.vmid) : undefined;
            const effectiveState = live?.status ?? r.observed_state;
            const stateInfo = STATE_META[effectiveState] ?? {
              label: effectiveState,
              dot: "bg-[var(--nite-text-muted)]",
              badge:
                "bg-white/[0.06] text-[var(--nite-text-secondary)] border-[var(--nite-border-subtle)]",
            };
            const locked = r.observed_state === "pending_approval" || r.vmid == null;
            const isRunning = effectiveState === "running";
            const isLxc = r.resource_type === "lxc";
            const externalPending = pendingByResourceId.get(r.id);

            return (
              <article
                key={r.id}
                className="nite-card flex flex-col justify-between p-5 transition-colors"
              >
                <div>
                  <div className="flex items-start justify-between gap-3">
                    <div className="min-w-0">
                      <div className="flex flex-wrap items-center gap-2">
                        <span
                          className={`rounded px-2 py-0.5 font-mono text-[10px] font-semibold uppercase ${
                            isLxc
                              ? "bg-[var(--nite-brand-accent)]/15 text-[var(--nite-brand-accent)]"
                              : "bg-[var(--nite-status-validated)]/15 text-[var(--nite-status-validated)]"
                          }`}
                        >
                          {r.resource_type}
                        </span>
                        <span className="font-mono text-xs text-[var(--nite-text-muted)]">
                          #{r.vmid ?? "—"}
                        </span>
                      </div>
                      <h2 className="mt-2 truncate font-heading text-xl font-semibold text-[var(--nite-text-primary)]">
                        {r.name}
                      </h2>
                      <p className="mt-0.5 truncate text-xs text-[var(--nite-text-muted)]">
                        {projectNames.get(r.project_id) ?? "Projeto"} · {r.node ?? "—"}
                      </p>
                    </div>

                    <span
                      className={`inline-flex shrink-0 items-center gap-1.5 rounded-full border px-2.5 py-1 font-mono text-[10px] uppercase ${stateInfo.badge}`}
                    >
                      <span className={`h-1.5 w-1.5 rounded-full ${stateInfo.dot}`} />
                      {stateInfo.label}
                    </span>
                  </div>

                  {/* Specs & live telemetry */}
                  <div className="mt-4 grid grid-cols-3 gap-2 rounded-lg border border-[var(--nite-border-subtle)] bg-[#09090a]/60 p-3 text-xs">
                    <div>
                      <div className="flex items-center gap-1 text-[10px] text-[var(--nite-text-muted)]">
                        <Cpu className="h-3 w-3" /> vCPU
                      </div>
                      <div className="mt-0.5 font-mono font-semibold text-[var(--nite-text-primary)]">
                        {r.cpu_cores}
                      </div>
                      {live?.cpu_usage_pct != null && (
                        <div className="font-mono text-[10px] text-[var(--nite-brand-accent)]">
                          {live.cpu_usage_pct}% uso
                        </div>
                      )}
                    </div>
                    <div>
                      <div className="flex items-center gap-1 text-[10px] text-[var(--nite-text-muted)]">
                        <MemoryStick className="h-3 w-3" /> RAM
                      </div>
                      <div className="mt-0.5 font-mono font-semibold text-[var(--nite-text-primary)]">
                        {r.memory_mib >= 1024
                          ? `${(r.memory_mib / 1024).toFixed(r.memory_mib % 1024 === 0 ? 0 : 1)} GiB`
                          : `${r.memory_mib} MiB`}
                      </div>
                      {live?.memory_used_bytes != null && (
                        <div className="font-mono text-[10px] text-[var(--nite-brand-accent)]">
                          {formatBytes(live.memory_used_bytes)}
                        </div>
                      )}
                    </div>
                    <div>
                      <div className="flex items-center gap-1 text-[10px] text-[var(--nite-text-muted)]">
                        <HardDrive className="h-3 w-3" /> Disco
                      </div>
                      <div className="mt-0.5 font-mono font-semibold text-[var(--nite-text-primary)]">
                        {r.storage_gib} GiB
                      </div>
                      <div className="truncate font-mono text-[10px] text-[var(--nite-text-muted)]">
                        {r.storage_pool}
                      </div>
                    </div>
                  </div>

                  {/* Secondary details */}
                  <div className="mt-3 space-y-1.5 text-[11px] text-[var(--nite-text-secondary)]">
                    <div className="flex items-center justify-between gap-2">
                      <span className="flex items-center gap-1 text-[var(--nite-text-muted)]">
                        <Network className="h-3 w-3" /> Endereço IP
                      </span>
                      {(() => {
                        const ip = cleanIp(r.ipv4_address);
                        if (ip) {
                          return (
                            <span className="flex items-center gap-1.5 font-mono text-[var(--nite-brand-accent)]">
                              <span>{ip}</span>
                              <button
                                type="button"
                                onClick={() => copyText(`ip-${r.id}`, ip)}
                                title="Copiar IP"
                                aria-label={`Copiar IP ${ip}`}
                                className="rounded p-0.5 text-[var(--nite-text-muted)] hover:bg-white/10 hover:text-white"
                              >
                                {copiedKey === `ip-${r.id}` ? (
                                  <Check className="h-3 w-3 text-[var(--nite-status-done)]" />
                                ) : (
                                  <Copy className="h-3 w-3" />
                                )}
                              </button>
                            </span>
                          );
                        }
                        return (
                          <span className="font-mono text-[var(--nite-text-muted)]">
                            {isRunning ? "Aguardando IP (DHCP)..." : "Sem IP ativo"}
                          </span>
                        );
                      })()}
                    </div>
                    <div className="flex items-center justify-between gap-2">
                      <span className="text-[var(--nite-text-muted)]">Bridge</span>
                      <span className="truncate font-mono">{r.bridge}</span>
                    </div>
                    <div className="flex items-center justify-between gap-2">
                      <span className="text-[var(--nite-text-muted)]">Imagem</span>
                      <span className="truncate font-mono" title={r.template}>
                        {r.template.split("/").pop() ?? r.template}
                      </span>
                    </div>
                  </div>

                  {r.last_error && (
                    <div className="mt-3 flex items-start gap-2 rounded border border-[var(--nite-status-error)]/30 bg-[var(--nite-status-error)]/10 px-2.5 py-2 text-[11px] text-[var(--nite-status-error)]">
                      <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                      <span className="line-clamp-2" title={r.last_error}>
                        {r.last_error}
                      </span>
                    </div>
                  )}

                  {externalPending && (
                    <div className="mt-3 flex items-center justify-between gap-2 rounded border border-[var(--nite-status-warning)]/30 bg-[var(--nite-status-warning)]/10 px-2.5 py-2 text-[11px] text-[var(--nite-status-warning)]">
                      <span className="truncate">
                        Ação pendente: {ACTION_LABELS[externalPending.action_name] ?? externalPending.action_name}
                      </span>
                      <button
                        type="button"
                        onClick={() => openExternalPendingModal(externalPending, r)}
                        className="shrink-0 font-mono underline hover:text-white"
                      >
                        Revisar
                      </button>
                    </div>
                  )}
                </div>

                {/* Action bar */}
                <div className="mt-4 flex flex-wrap items-center gap-1.5 border-t border-[var(--nite-border-subtle)] pt-3.5">
                  <button
                    type="button"
                    disabled={locked}
                    onClick={() => openConnectModal(r)}
                    className="nite-btn-ghost flex items-center gap-1 px-2.5 py-1.5 text-[11px] text-[var(--nite-brand-accent)] disabled:opacity-35"
                  >
                    <Terminal className="h-3 w-3" />
                    Conectar
                  </button>
                  {!isRunning && (
                    <button
                      type="button"
                      disabled={locked}
                      onClick={() => openPowerModal(r, "start_resource")}
                      className="nite-btn-ghost flex items-center gap-1 px-2.5 py-1.5 text-[11px] text-[var(--nite-status-done)] disabled:opacity-35"
                    >
                      <Play className="h-3 w-3" />
                      Iniciar
                    </button>
                  )}
                  {isRunning && (
                    <button
                      type="button"
                      disabled={locked}
                      onClick={() => openPowerModal(r, "shutdown_resource")}
                      className="nite-btn-ghost flex items-center gap-1 px-2.5 py-1.5 text-[11px] disabled:opacity-35"
                    >
                      <Power className="h-3 w-3" />
                      Desligar
                    </button>
                  )}
                  <button
                    type="button"
                    disabled={locked}
                    onClick={() => openPowerModal(r, "restart_resource")}
                    className="nite-btn-ghost flex items-center gap-1 px-2.5 py-1.5 text-[11px] disabled:opacity-35"
                  >
                    <RotateCw className="h-3 w-3" />
                    Reiniciar
                  </button>
                  <button
                    type="button"
                    disabled={locked}
                    onClick={() => openResizeModal(r)}
                    className="nite-btn-ghost flex items-center gap-1 px-2.5 py-1.5 text-[11px] disabled:opacity-35"
                  >
                    <Scaling className="h-3 w-3" />
                    Redimensionar
                  </button>
                  <button
                    type="button"
                    disabled={locked}
                    onClick={() => openDeleteModal(r)}
                    className="nite-btn-ghost ml-auto flex items-center gap-1 px-2.5 py-1.5 text-[11px] text-[var(--nite-status-error)] disabled:opacity-35"
                  >
                    <Trash2 className="h-3 w-3" />
                    Excluir
                  </button>
                </div>
              </article>
            );
          })}
        </section>
      )}

      {/* Create Resource Modal (2 steps: configure -> confirm alteration) */}
      <dialog
        ref={createDialogRef}
        aria-labelledby="create-resource-title"
        className="w-[min(94vw,38rem)]"
        {...(!modalBusy && !startCreatePlanMutation.isPending && createStep !== "creating"
          ? ({ closedby: "any" } as Record<string, string>)
          : {})}
        onClick={(e) =>
          handleDialogBackdropFallback(
            e,
            !modalBusy && !startCreatePlanMutation.isPending && createStep !== "creating",
            () => void cancelCreateModal(),
          )
        }
        onCancel={(e) => {
          if (modalBusy || startCreatePlanMutation.isPending || createStep === "creating") {
            e.preventDefault();
            return;
          }
          e.preventDefault();
          void cancelCreateModal();
        }}
        onClose={(e) => {
          e.currentTarget.returnValue = "";
        }}
      >
        <div className="p-6">
          <div className="mb-5 flex items-start justify-between gap-4">
            <div>
              <h1
                id="create-resource-title"
                className="font-heading text-xl font-semibold text-[var(--nite-text-primary)]"
              >
                {createStep === "form"
                  ? "Criar recurso"
                  : createStep === "confirm"
                    ? "Confirmar criação"
                    : createStep === "creating"
                      ? "Criando recurso..."
                      : "Como conectar"}
              </h1>
              <p className="mt-0.5 text-xs text-[var(--nite-text-muted)]">
                {createStep === "form"
                  ? "Configure o container LXC ou máquina virtual antes de confirmar."
                  : createStep === "confirm"
                    ? "Revise os dados e confirme a alteração. A resposta completa será salva no Histórico."
                    : createStep === "creating"
                      ? "Aguarde enquanto o recurso é provisionado e o endereço IP é obtido."
                      : "Use as instruções abaixo para acessar o seu recurso."}
              </p>
            </div>
            <button
              type="button"
              onClick={() => void cancelCreateModal()}
              disabled={modalBusy || startCreatePlanMutation.isPending || createStep === "creating"}
              className="rounded p-1 text-[var(--nite-text-muted)] hover:bg-white/10 hover:text-white disabled:opacity-40"
              aria-label="Fechar modal"
            >
              <X className="h-4 w-4" />
            </button>
          </div>

          {createError && (
            <div className="mb-4 rounded border border-[var(--nite-status-error)]/40 bg-[var(--nite-status-error)]/10 px-3 py-2 text-xs text-[var(--nite-status-error)]">
              {createError}
            </div>
          )}

          {createStep === "form" ? (
            <form
              onSubmit={(e) => {
                e.preventDefault();
                startCreatePlanMutation.mutate();
              }}
              className="space-y-3.5 text-xs"
            >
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

              <div className="grid grid-cols-2 gap-2.5">
                <button
                  type="button"
                  onClick={() => setResourceType("lxc")}
                  className={`rounded-lg border px-3 py-2.5 text-left transition-colors ${
                    resourceType === "lxc"
                      ? "border-[var(--nite-brand-accent)] bg-[var(--nite-brand-soft)] text-white"
                      : "border-[var(--nite-border-subtle)] text-[var(--nite-text-secondary)]"
                  }`}
                >
                  <div className="font-mono text-xs font-semibold">Container LXC</div>
                  <div className="mt-0.5 text-[10px] text-[var(--nite-text-muted)]">
                    Unprivileged · VMID 200+
                  </div>
                </button>
                <button
                  type="button"
                  onClick={() => setResourceType("vm")}
                  className={`rounded-lg border px-3 py-2.5 text-left transition-colors ${
                    resourceType === "vm"
                      ? "border-[var(--nite-brand-accent)] bg-[var(--nite-brand-soft)] text-white"
                      : "border-[var(--nite-border-subtle)] text-[var(--nite-text-secondary)]"
                  }`}
                >
                  <div className="font-mono text-xs font-semibold">Máquina Virtual (VM)</div>
                  <div className="mt-0.5 text-[10px] text-[var(--nite-text-muted)]">
                    QEMU/KVM · VMID 100+
                  </div>
                </button>
              </div>

              <label className="block space-y-1">
                <span className="text-[var(--nite-text-secondary)]">Hostname</span>
                <input
                  required
                  autoFocus
                  value={hostname}
                  onChange={(e) => setHostname(e.target.value)}
                  placeholder="ex.: api-teste"
                  className="w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-3 py-2 font-mono"
                />
              </label>

              {resourceType === "vm" && (
                <label className="block space-y-1">
                  <span className="text-[var(--nite-text-secondary)]">Usuário SSH da VM</span>
                  <input required pattern="[a-z][a-z0-9_-]*" maxLength={32} value={sshUsername} onChange={(e) => setSshUsername(e.target.value)}
                    placeholder="debian-template"
                    className="w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-3 py-2 font-mono" />
                </label>
              )}
              <label className="block space-y-1">
                  <span className="text-[var(--nite-text-secondary)]">Chave pública SSH {resourceType === "lxc" ? "do root" : "da VM"}</span>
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

              <div className="grid gap-3 sm:grid-cols-2">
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
                  <span className="text-[var(--nite-text-secondary)]">
                    Template ({resourceType === "lxc" ? "LXC" : "VM Cloud-Init"})
                  </span>
                  <select
                    required
                    value={template}
                    onChange={(e) => setTemplate(e.target.value)}
                    className="w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-3 py-2 font-mono text-[11px]"
                  >
                    {matchingTemplates.length === 0 ? (
                      <option value="">Nenhum template em {node}</option>
                    ) : (
                      matchingTemplates.map((t) => (
                        <option key={t.volid} value={t.volid}>
                          {resourceType === "vm" ? `${t.format} (VMID ${t.volid.split(":").at(-1)})` : t.volid}
                        </option>
                      ))
                    )}
                  </select>
                  {resourceType === "lxc" && /alpine.*default/i.test(template) && (
                    <span className="block text-[10px] text-[var(--nite-status-warning)]">
                      Nota: o template oficial alpine-default do Proxmox não traz openssh pré-instalado. Para SSH imediato sem configuração manual, use um template com openssh (ex.: debian-standard ou template alpine preparado pelo NITE).
                    </span>
                  )}
                </label>
              </div>

              <div className="grid grid-cols-2 gap-3">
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

              <div className="grid grid-cols-3 gap-3">
                <label className="block space-y-1">
                  <span className="text-[var(--nite-text-secondary)]">vCPU</span>
                  <input
                    type="number"
                    min={1}
                    max={16}
                    value={cpuCores}
                    onChange={(e) => setCpuCores(Number(e.target.value))}
                    className="w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-2.5 py-2 font-mono"
                  />
                </label>
                <label className="block space-y-1">
                  <span className="text-[var(--nite-text-secondary)]">RAM (MiB)</span>
                  <input
                    type="number"
                    min={128}
                    step={128}
                    value={memoryMib}
                    onChange={(e) => setMemoryMib(Number(e.target.value))}
                    className="w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-2.5 py-2 font-mono"
                  />
                </label>
                <label className="block space-y-1">
                  <span className="text-[var(--nite-text-secondary)]">Disco (GiB)</span>
                  <input
                    type="number"
                    min={2}
                    value={storageGib}
                    onChange={(e) => setStorageGib(Number(e.target.value))}
                    className="w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-2.5 py-2 font-mono"
                  />
                </label>
              </div>

              <div className="flex items-center justify-end gap-2.5 border-t border-[var(--nite-border-subtle)] pt-4">
                <button
                  type="button"
                  onClick={() => void cancelCreateModal()}
                  className="nite-btn-ghost px-4 py-2 text-xs"
                >
                  Cancelar
                </button>
                <button
                  type="submit"
                  disabled={startCreatePlanMutation.isPending || !projectId || !template}
                  className="nite-btn-primary flex items-center gap-2 px-4 py-2 text-xs font-medium disabled:opacity-50"
                >
                  {startCreatePlanMutation.isPending && (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  )}
                  Revisar e confirmar
                </button>
              </div>
            </form>
          ) : createStep === "confirm" ? (
            <div className="space-y-4 text-xs">
              <div className="rounded-lg border border-[var(--nite-border-subtle)] bg-[#09090a] p-4">
                <div className="grid grid-cols-2 gap-y-2.5 gap-x-4">
                  <div>
                    <div className="text-[10px] text-[var(--nite-text-muted)]">Tipo</div>
                    <div className="font-mono uppercase text-[var(--nite-brand-accent)]">
                      {resourceType}
                    </div>
                  </div>
                  <div>
                    <div className="text-[10px] text-[var(--nite-text-muted)]">VMID reservado</div>
                    <div className="font-mono text-[var(--nite-text-primary)]">
                      {String(
                        (pendingApproval?.normalized_params as Record<string, unknown> | undefined)
                          ?.vmid ?? "—",
                      )}
                    </div>
                  </div>
                  <div>
                    <div className="text-[10px] text-[var(--nite-text-muted)]">Hostname</div>
                    <div className="font-mono font-medium text-[var(--nite-text-primary)]">
                      {String(
                        (pendingApproval?.normalized_params as Record<string, unknown> | undefined)
                          ?.hostname ?? hostname,
                      )}
                    </div>
                  </div>
                  <div>
                    <div className="text-[10px] text-[var(--nite-text-muted)]">Nó</div>
                    <div className="font-mono text-[var(--nite-text-primary)]">{node}</div>
                  </div>
                  <div>
                    <div className="text-[10px] text-[var(--nite-text-muted)]">Capacidade</div>
                    <div className="font-mono text-[var(--nite-text-primary)]">
                      {cpuCores} vCPU · {memoryMib} MiB · {storageGib} GiB
                    </div>
                  </div>
                  <div>
                    <div className="text-[10px] text-[var(--nite-text-muted)]">Storage / Rede</div>
                    <div className="font-mono text-[var(--nite-text-primary)]">
                      {storagePool} / {bridge}
                    </div>
                  </div>
                </div>
              </div>

              <div className="flex items-center gap-2 text-xs">
                {planStatus === "preparing" && (
                  <>
                    <Loader2 className="h-4 w-4 animate-spin text-[var(--nite-brand-accent)]" />
                    <span className="text-[var(--nite-text-secondary)]">
                      Validando configuração...
                    </span>
                  </>
                )}
                {planStatus === "ready" && (
                  <>
                    <CheckCircle2 className="h-4 w-4 text-[var(--nite-status-done)]" />
                    <span className="text-[var(--nite-status-done)]">
                      Validação concluída. Pronto para confirmar.
                    </span>
                  </>
                )}
                {planStatus === "error" && (
                  <span className="text-[var(--nite-status-error)]">
                    {planError ?? "Falha na validação."}
                  </span>
                )}
              </div>

              {pendingApproval?.plan_output && (
                <details className="rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-3 py-2">
                  <summary className="cursor-pointer select-none font-mono text-[11px] text-[var(--nite-text-muted)] hover:text-[var(--nite-text-secondary)]">
                    Detalhes técnicos da validação
                  </summary>
                  <pre className="mt-2 max-h-40 overflow-auto whitespace-pre-wrap font-mono text-[10px] text-[var(--nite-text-secondary)]">
                    {pendingApproval.plan_output}
                  </pre>
                </details>
              )}

              <label className="flex cursor-pointer items-center gap-2.5 rounded border border-[var(--nite-border-subtle)] bg-white/[0.02] px-3 py-2.5">
                <input
                  type="checkbox"
                  checked={createAck}
                  onChange={(e) => setCreateAck(e.target.checked)}
                  className="accent-[var(--nite-brand-primary)]"
                />
                <span className="text-[var(--nite-text-primary)]">
                  Confirmo a criação deste recurso no cluster
                </span>
              </label>

              <div className="flex items-center justify-end gap-2.5 border-t border-[var(--nite-border-subtle)] pt-4">
                <button
                  type="button"
                  disabled={modalBusy}
                  onClick={() => void cancelCreateModal()}
                  className="nite-btn-ghost px-4 py-2 text-xs disabled:opacity-40"
                >
                  Cancelar
                </button>
                <button
                  type="button"
                  disabled={modalBusy || planStatus !== "ready" || !createAck}
                  onClick={() => void handleConfirmCreate()}
                  className="nite-btn-primary flex items-center gap-2 px-4 py-2 text-xs font-medium disabled:opacity-45"
                >
                  {modalBusy && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                  Confirmar criação
                </button>
              </div>
            </div>
          ) : createStep === "creating" ? (
            <div className="flex flex-col items-center justify-center gap-3 py-8 text-center text-xs">
              <Loader2 className="h-7 w-7 animate-spin text-[var(--nite-brand-accent)]" />
              <div className="font-medium text-[var(--nite-text-primary)]">
                Provisionando {createdResourceInfo?.name ?? "recurso"}...
              </div>
              <p className="max-w-sm text-[var(--nite-text-muted)]">
                Assim que estiver ativo, exibiremos o endereço IP e o comando para conectar.
              </p>
            </div>
          ) : (
            <div className="space-y-4 text-xs">
              {createdResourceInfo && (
                <div className="space-y-3 rounded-lg border border-[var(--nite-border-subtle)] bg-[#09090a] p-4">
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-[var(--nite-text-muted)]">Recurso</span>
                    <span className="font-mono font-medium text-[var(--nite-text-primary)]">
                      {createdResourceInfo.name}
                      {createdResourceInfo.vmid != null ? ` (#${createdResourceInfo.vmid})` : ""}
                    </span>
                  </div>
                  <div className="flex items-center justify-between gap-2">
                    <span className="text-[var(--nite-text-muted)]">Endereço IP</span>
                    {createdResourceInfo.ipv4 ? (
                      <span className="flex items-center gap-1.5 font-mono text-[var(--nite-brand-accent)]">
                        {createdResourceInfo.ipv4}
                        <button
                          type="button"
                          onClick={() =>
                            copyText("created-ip", createdResourceInfo.ipv4 ?? "")
                          }
                          className="rounded p-0.5 text-[var(--nite-text-muted)] hover:bg-white/10 hover:text-white"
                          aria-label="Copiar IP"
                        >
                          {copiedKey === "created-ip" ? (
                            <Check className="h-3.5 w-3.5 text-[var(--nite-status-done)]" />
                          ) : (
                            <Copy className="h-3.5 w-3.5" />
                          )}
                        </button>
                      </span>
                    ) : (
                      <span className="font-mono text-[var(--nite-text-muted)]">
                        Aguardando IP (DHCP)...
                      </span>
                    )}
                  </div>
                </div>
              )}

              {createdResourceInfo?.resourceType === "lxc" ? (
                <div className="space-y-2.5">
                  <p className="text-[var(--nite-text-secondary)]">
                    Conecte via SSH usando a chave privada correspondente à chave pública informada (nenhuma senha é solicitada):
                  </p>
                  <div className="flex items-center justify-between gap-2 rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-3 py-2.5 font-mono text-[12px] text-[var(--nite-brand-accent)]">
                    <code className="truncate">
                      {`ssh root@${createdResourceInfo.ipv4 ?? "<IP_DO_LXC>"}`}
                    </code>
                    <button
                      type="button"
                      onClick={() =>
                        copyText(
                          "created-ssh",
                          `ssh root@${createdResourceInfo.ipv4 ?? "<IP_DO_LXC>"}`,
                        )
                      }
                      className="nite-btn-ghost flex shrink-0 items-center gap-1 px-2 py-1 text-[10px]"
                    >
                      {copiedKey === "created-ssh" ? (
                        <Check className="h-3 w-3 text-[var(--nite-status-done)]" />
                      ) : (
                        <Copy className="h-3 w-3" />
                      )}
                      Copiar
                    </button>
                  </div>
                  <p className="text-[11px] text-[var(--nite-text-muted)]">
                    Se a chave privada não estiver no caminho padrão, informe-a com{" "}
                    <code className="font-mono text-[var(--nite-text-secondary)]">
                      {`ssh -i ~/.ssh/sua_chave root@${createdResourceInfo.ipv4 ?? "<IP_DO_LXC>"}`}
                    </code>
                    .
                  </p>
                </div>
              ) : (
                <div className="space-y-2">
                  <p className="text-[var(--nite-text-secondary)]">
                    A VM foi criada a partir de um template Cloud-Init. Use a chave privada correspondente à chave pública informada.
                  </p>
                  {createdResourceInfo?.ipv4 && (
                    <div className="rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-3 py-2 font-mono text-[12px] text-[var(--nite-brand-accent)]">
                      {`ssh -i ~/.ssh/sua_chave ${createdResourceInfo.sshUsername ?? "<usuario>"}@${createdResourceInfo.ipv4}`}
                    </div>
                  )}
                </div>
              )}

              <div className="flex items-center justify-end border-t border-[var(--nite-border-subtle)] pt-4">
                <button
                  type="button"
                  autoFocus
                  onClick={() => void cancelCreateModal()}
                  className="nite-btn-primary px-4 py-2 text-xs font-medium"
                >
                  Concluir
                </button>
              </div>
            </div>
          )}
        </div>
      </dialog>

      {/* Resize Resource Modal */}
      <dialog
        ref={resizeDialogRef}
        aria-labelledby="resize-resource-title"
        className="w-[min(94vw,30rem)]"
        {...(!modalBusy && !startResizePlanMutation.isPending
          ? ({ closedby: "any" } as Record<string, string>)
          : {})}
        onClick={(e) =>
          handleDialogBackdropFallback(
            e,
            !modalBusy && !startResizePlanMutation.isPending,
            () => void cancelResizeModal(),
          )
        }
        onCancel={(e) => {
          if (modalBusy || startResizePlanMutation.isPending) {
            e.preventDefault();
            return;
          }
          e.preventDefault();
          void cancelResizeModal();
        }}
        onClose={(e) => {
          e.currentTarget.returnValue = "";
        }}
      >
        <div className="p-6">
          <div className="mb-5 flex items-start justify-between gap-4">
            <div>
              <h1
                id="resize-resource-title"
                className="font-heading text-lg font-semibold text-[var(--nite-text-primary)]"
              >
                {resizeStep === "form" ? "Redimensionar recurso" : "Confirmar alteração"}
              </h1>
              {resizeTarget && (
                <p className="mt-0.5 font-mono text-xs text-[var(--nite-text-muted)]">
                  {resizeTarget.name} · #{resizeTarget.vmid ?? "—"}
                </p>
              )}
            </div>
            <button
              type="button"
              onClick={() => void cancelResizeModal()}
              disabled={modalBusy || startResizePlanMutation.isPending}
              className="rounded p-1 text-[var(--nite-text-muted)] hover:bg-white/10 hover:text-white disabled:opacity-40"
              aria-label="Fechar modal"
            >
              <X className="h-4 w-4" />
            </button>
          </div>

          {resizeError && (
            <div className="mb-4 rounded border border-[var(--nite-status-error)]/40 bg-[var(--nite-status-error)]/10 px-3 py-2 text-xs text-[var(--nite-status-error)]">
              {resizeError}
            </div>
          )}

          {resizeStep === "form" && resizeTarget ? (
            <form
              onSubmit={(e) => {
                e.preventDefault();
                startResizePlanMutation.mutate();
              }}
              className="space-y-4 text-xs"
            >
              <div className="grid grid-cols-3 gap-3">
                <label className="block space-y-1">
                  <span className="text-[var(--nite-text-secondary)]">vCPU</span>
                  <input
                    type="number"
                    min={1}
                    max={64}
                    autoFocus
                    value={resizeCpu}
                    onChange={(e) => setResizeCpu(Number(e.target.value))}
                    className="w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-2.5 py-2 font-mono"
                  />
                </label>
                <label className="block space-y-1">
                  <span className="text-[var(--nite-text-secondary)]">RAM (MiB)</span>
                  <input
                    type="number"
                    min={128}
                    step={128}
                    value={resizeMem}
                    onChange={(e) => setResizeMem(Number(e.target.value))}
                    className="w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-2.5 py-2 font-mono"
                  />
                </label>
                <label className="block space-y-1">
                  <span className="text-[var(--nite-text-secondary)]">Disco (GiB)</span>
                  <input
                    type="number"
                    min={resizeTarget.storage_gib}
                    value={resizeDisk}
                    onChange={(e) => setResizeDisk(Number(e.target.value))}
                    className="w-full rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-2.5 py-2 font-mono"
                  />
                </label>
              </div>
              <p className="text-[11px] text-[var(--nite-text-muted)]">
                Atual: {resizeTarget.cpu_cores} vCPU · {resizeTarget.memory_mib} MiB ·{" "}
                {resizeTarget.storage_gib} GiB (redução de disco não é permitida).
              </p>

              <div className="flex items-center justify-end gap-2.5 border-t border-[var(--nite-border-subtle)] pt-4">
                <button
                  type="button"
                  onClick={() => void cancelResizeModal()}
                  className="nite-btn-ghost px-4 py-2 text-xs"
                >
                  Cancelar
                </button>
                <button
                  type="submit"
                  disabled={startResizePlanMutation.isPending}
                  className="nite-btn-primary flex items-center gap-2 px-4 py-2 text-xs font-medium disabled:opacity-50"
                >
                  {startResizePlanMutation.isPending && (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  )}
                  Revisar alteração
                </button>
              </div>
            </form>
          ) : (
            <div className="space-y-4 text-xs">
              <div className="rounded-lg border border-[var(--nite-border-subtle)] bg-[#09090a] p-3.5 font-mono text-[11px] text-[var(--nite-text-secondary)]">
                {resizeTarget && (
                  <div>
                    {resizeTarget.cpu_cores} → <span className="text-white">{resizeCpu} vCPU</span> ·{" "}
                    {resizeTarget.memory_mib} → <span className="text-white">{resizeMem} MiB</span> ·{" "}
                    {resizeTarget.storage_gib} → <span className="text-white">{resizeDisk} GiB</span>
                  </div>
                )}
              </div>

              <div className="flex items-center gap-2">
                {planStatus === "preparing" && (
                  <>
                    <Loader2 className="h-4 w-4 animate-spin text-[var(--nite-brand-accent)]" />
                    <span className="text-[var(--nite-text-secondary)]">Validando alteração...</span>
                  </>
                )}
                {planStatus === "ready" && (
                  <>
                    <CheckCircle2 className="h-4 w-4 text-[var(--nite-status-done)]" />
                    <span className="text-[var(--nite-status-done)]">Validação concluída.</span>
                  </>
                )}
                {planStatus === "error" && (
                  <span className="text-[var(--nite-status-error)]">
                    {planError ?? "Falha na validação."}
                  </span>
                )}
              </div>

              {pendingApproval?.plan_output && (
                <details className="rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-3 py-2">
                  <summary className="cursor-pointer select-none font-mono text-[11px] text-[var(--nite-text-muted)]">
                    Detalhes técnicos da validação
                  </summary>
                  <pre className="mt-2 max-h-40 overflow-auto whitespace-pre-wrap font-mono text-[10px] text-[var(--nite-text-secondary)]">
                    {pendingApproval.plan_output}
                  </pre>
                </details>
              )}

              <label className="flex cursor-pointer items-center gap-2.5 rounded border border-[var(--nite-border-subtle)] bg-white/[0.02] px-3 py-2.5">
                <input
                  type="checkbox"
                  checked={resizeAck}
                  onChange={(e) => setResizeAck(e.target.checked)}
                  className="accent-[var(--nite-brand-primary)]"
                />
                <span>Confirmo esta alteração de capacidade</span>
              </label>

              <div className="flex items-center justify-end gap-2.5 border-t border-[var(--nite-border-subtle)] pt-4">
                <button
                  type="button"
                  disabled={modalBusy}
                  onClick={() => void cancelResizeModal()}
                  className="nite-btn-ghost px-4 py-2 text-xs disabled:opacity-40"
                >
                  Cancelar
                </button>
                <button
                  type="button"
                  disabled={modalBusy || planStatus !== "ready" || !resizeAck}
                  onClick={() => void handleConfirmResize()}
                  className="nite-btn-primary flex items-center gap-2 px-4 py-2 text-xs font-medium disabled:opacity-45"
                >
                  {modalBusy && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                  Confirmar alteração
                </button>
              </div>
            </div>
          )}
        </div>
      </dialog>

      {/* Power / Delete / External Pending Confirmation Modal */}
      <dialog
        ref={confirmDialogRef}
        aria-labelledby="confirm-action-title"
        className="w-[min(94vw,28rem)]"
        {...(!modalBusy ? ({ closedby: "any" } as Record<string, string>) : {})}
        onClick={(e) =>
          handleDialogBackdropFallback(e, !modalBusy, () => void cancelConfirmModal())
        }
        onCancel={(e) => {
          if (modalBusy) {
            e.preventDefault();
            return;
          }
          e.preventDefault();
          void cancelConfirmModal();
        }}
        onClose={(e) => {
          e.currentTarget.returnValue = "";
        }}
      >
        <div className="p-6">
          <div className="mb-4 flex items-start justify-between gap-4">
            <div>
              <h1
                id="confirm-action-title"
                className="font-heading text-lg font-semibold text-[var(--nite-text-primary)]"
              >
                {confirmTarget?.actionName === "delete_resource"
                  ? "Confirmar exclusão"
                  : "Confirmar alteração"}
              </h1>
              <p className="mt-0.5 text-xs text-[var(--nite-text-muted)]">
                {ACTION_LABELS[confirmTarget?.actionName ?? ""] ?? confirmTarget?.actionName}
              </p>
            </div>
            <button
              type="button"
              onClick={() => void cancelConfirmModal()}
              disabled={modalBusy}
              className="rounded p-1 text-[var(--nite-text-muted)] hover:bg-white/10 hover:text-white disabled:opacity-40"
              aria-label="Fechar modal"
            >
              <X className="h-4 w-4" />
            </button>
          </div>

          {confirmError && (
            <div className="mb-4 rounded border border-[var(--nite-status-error)]/40 bg-[var(--nite-status-error)]/10 px-3 py-2 text-xs text-[var(--nite-status-error)]">
              {confirmError}
            </div>
          )}

          {confirmTarget && (
            <div className="space-y-4 text-xs">
              {confirmTarget.resource && (
                <div className="rounded-lg border border-[var(--nite-border-subtle)] bg-[#09090a] p-3.5">
                  <div className="font-medium text-[var(--nite-text-primary)]">
                    {confirmTarget.resource.name}
                  </div>
                  <div className="mt-1 font-mono text-[11px] text-[var(--nite-text-muted)]">
                    {confirmTarget.resource.resource_type.toUpperCase()} · #
                    {confirmTarget.resource.vmid ?? "—"} · {confirmTarget.resource.node ?? "—"}
                  </div>
                </div>
              )}

              {confirmTarget.kind === "external" && confirmTarget.existingApproval && (
                <p className="text-[var(--nite-text-secondary)]">
                  {confirmTarget.existingApproval.summary}
                </p>
              )}

              {confirmTarget.actionName === "delete_resource" && (
                <div className="flex items-start gap-2 rounded border border-[var(--nite-status-error)]/30 bg-[var(--nite-status-error)]/10 px-3 py-2 text-[var(--nite-status-error)]">
                  <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" />
                  <span>
                    Esta ação removerá permanentemente o recurso e liberará o VMID após execução.
                  </span>
                </div>
              )}

              {PLAN_REQUIRED_ACTIONS.has(confirmTarget.actionName) && (
                <div className="flex items-center gap-2">
                  {planStatus === "preparing" && (
                    <>
                      <Loader2 className="h-4 w-4 animate-spin text-[var(--nite-brand-accent)]" />
                      <span className="text-[var(--nite-text-secondary)]">Validando alteração...</span>
                    </>
                  )}
                  {planStatus === "ready" && (
                    <>
                      <CheckCircle2 className="h-4 w-4 text-[var(--nite-status-done)]" />
                      <span className="text-[var(--nite-status-done)]">Validação concluída.</span>
                    </>
                  )}
                  {planStatus === "error" && (
                    <span className="text-[var(--nite-status-error)]">
                      {planError ?? "Falha na validação."}
                    </span>
                  )}
                </div>
              )}

              {pendingApproval?.plan_output && (
                <details className="rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-3 py-2">
                  <summary className="cursor-pointer select-none font-mono text-[11px] text-[var(--nite-text-muted)]">
                    Detalhes técnicos da validação
                  </summary>
                  <pre className="mt-2 max-h-40 overflow-auto whitespace-pre-wrap font-mono text-[10px] text-[var(--nite-text-secondary)]">
                    {pendingApproval.plan_output}
                  </pre>
                </details>
              )}

              {confirmTarget.actionName === "delete_resource" && (
                <label className="flex cursor-pointer items-center gap-2.5 rounded border border-[var(--nite-border-subtle)] bg-white/[0.02] px-3 py-2.5">
                  <input
                    type="checkbox"
                    checked={confirmAck}
                    onChange={(e) => setConfirmAck(e.target.checked)}
                    className="accent-[var(--nite-status-error)]"
                  />
                  <span>Confirmo que desejo excluir este recurso</span>
                </label>
              )}

              <div className="flex items-center justify-end gap-2.5 border-t border-[var(--nite-border-subtle)] pt-4">
                {confirmTarget.kind === "external" ? (
                  <button
                    type="button"
                    disabled={modalBusy}
                    onClick={() => void rejectExternalPending()}
                    className="nite-btn-ghost px-3.5 py-2 text-xs text-[var(--nite-status-error)] disabled:opacity-40"
                  >
                    Descartar solicitação
                  </button>
                ) : null}
                <button
                  type="button"
                  autoFocus={confirmTarget.actionName === "delete_resource"}
                  disabled={modalBusy}
                  onClick={() => void cancelConfirmModal()}
                  className="nite-btn-ghost px-4 py-2 text-xs disabled:opacity-40"
                >
                  Cancelar
                </button>
                <button
                  type="button"
                  disabled={
                    modalBusy ||
                    (PLAN_REQUIRED_ACTIONS.has(confirmTarget.actionName) && planStatus !== "ready") ||
                    (confirmTarget.actionName === "delete_resource" && !confirmAck)
                  }
                  onClick={() => void handleConfirmAction()}
                  className={`flex items-center gap-2 rounded-lg px-4 py-2 text-xs font-medium disabled:opacity-45 ${
                    confirmTarget.actionName === "delete_resource"
                      ? "bg-[var(--nite-status-error)] text-[#09090a] hover:opacity-90"
                      : "nite-btn-primary"
                  }`}
                >
                  {modalBusy && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                  {confirmTarget.actionName === "delete_resource"
                    ? "Confirmar exclusão"
                    : isPowerAction(confirmTarget.actionName)
                      ? "Confirmar"
                      : "Confirmar alteração"}
                </button>
              </div>
            </div>
          )}
        </div>
      </dialog>
      {/* Connect Instructions Modal */}
      <dialog
        ref={connectDialogRef}
        aria-labelledby="connect-resource-title"
        className="w-[min(94vw,30rem)]"
        {...({ closedby: "any" } as Record<string, string>)}
        onClick={(e) => handleDialogBackdropFallback(e, true, closeConnectModal)}
        onCancel={(e) => {
          e.preventDefault();
          closeConnectModal();
        }}
        onClose={(e) => {
          e.currentTarget.returnValue = "";
        }}
      >
        <div className="p-6">
          <div className="mb-4 flex items-start justify-between gap-4">
            <div>
              <h1
                id="connect-resource-title"
                className="font-heading text-lg font-semibold text-[var(--nite-text-primary)]"
              >
                Como conectar
              </h1>
              {connectTarget && (
                <p className="mt-0.5 font-mono text-xs text-[var(--nite-text-muted)]">
                  {connectTarget.name} · #{connectTarget.vmid ?? "—"}
                </p>
              )}
            </div>
            <button
              type="button"
              onClick={closeConnectModal}
              className="rounded p-1 text-[var(--nite-text-muted)] hover:bg-white/10 hover:text-white"
              aria-label="Fechar modal"
            >
              <X className="h-4 w-4" />
            </button>
          </div>

          {connectTarget && (() => {
            const ip = cleanIp(connectTarget.ipv4_address);
            const sshCmd = `ssh root@${ip ?? "<IP_DO_LXC>"}`;
            return (
              <div className="space-y-4 text-xs">
                <div className="flex items-center justify-between rounded-lg border border-[var(--nite-border-subtle)] bg-[#09090a] p-3.5">
                  <span className="text-[var(--nite-text-muted)]">Endereço IP</span>
                  {ip ? (
                    <span className="flex items-center gap-1.5 font-mono text-[var(--nite-brand-accent)]">
                      {ip}
                      <button
                        type="button"
                        onClick={() => copyText("connect-ip", ip)}
                        className="rounded p-0.5 text-[var(--nite-text-muted)] hover:bg-white/10 hover:text-white"
                        aria-label="Copiar IP"
                      >
                        {copiedKey === "connect-ip" ? (
                          <Check className="h-3.5 w-3.5 text-[var(--nite-status-done)]" />
                        ) : (
                          <Copy className="h-3.5 w-3.5" />
                        )}
                      </button>
                    </span>
                  ) : (
                    <span className="font-mono text-[var(--nite-text-muted)]">
                      Aguardando IP (DHCP)...
                    </span>
                  )}
                </div>

                {connectTarget.resource_type === "lxc" ? (
                  <div className="space-y-2">
                    <p className="text-[var(--nite-text-secondary)]">
                      Execute no seu terminal usando a chave privada cadastrada na criação:
                    </p>
                    <div className="flex items-center justify-between gap-2 rounded border border-[var(--nite-border-subtle)] bg-[#09090a] px-3 py-2.5 font-mono text-[12px] text-[var(--nite-brand-accent)]">
                      <code className="truncate">{sshCmd}</code>
                      <button
                        type="button"
                        onClick={() => copyText("connect-ssh", sshCmd)}
                        className="nite-btn-ghost flex shrink-0 items-center gap-1 px-2 py-1 text-[10px]"
                      >
                        {copiedKey === "connect-ssh" ? (
                          <Check className="h-3 w-3 text-[var(--nite-status-done)]" />
                        ) : (
                          <Copy className="h-3 w-3" />
                        )}
                        Copiar
                      </button>
                    </div>
                    <p className="text-[11px] text-[var(--nite-text-muted)]">
                      Caso use uma chave fora do padrão, adicione{" "}
                      <code className="font-mono text-[var(--nite-text-secondary)]">
                        -i ~/.ssh/sua_chave
                      </code>
                      .
                    </p>
                  </div>
                ) : (
                  <p className="text-[var(--nite-text-secondary)]">
                    A VM usa Cloud-Init. Acesse com a chave privada correspondente via{" "}
                    <code className="font-mono text-[var(--nite-brand-accent)]">
                      {`ssh -i ~/.ssh/sua_chave ${connectTarget.ssh_username ?? "<usuario>"}@${ip ?? "<IP_DA_VM>"}`}
                    </code>
                    .
                  </p>
                )}

                <div className="flex justify-end border-t border-[var(--nite-border-subtle)] pt-4">
                  <button
                    type="button"
                    autoFocus
                    onClick={closeConnectModal}
                    className="nite-btn-primary px-4 py-2 text-xs font-medium"
                  >
                    Fechar
                  </button>
                </div>
              </div>
            );
          })()}
        </div>
      </dialog>
    </AppShell>
  );
}
