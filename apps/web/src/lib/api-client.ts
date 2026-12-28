import type { components } from "./api-types";

export type HealthResponse = components["schemas"]["HealthResponse"];
export type AuthConfigResponse = components["schemas"]["AuthConfigResponse"];
export type MeResponse = components["schemas"]["MeResponse"];
export type TenantUserDto = components["schemas"]["TenantUserDto"];
export type UserProjectAccessDto = components["schemas"]["UserProjectAccessDto"];
export type ClusterOverviewDto = components["schemas"]["ClusterOverviewDto"];
export type ProxmoxNodeDto = components["schemas"]["ProxmoxNodeDto"];
export type ProxmoxGuestDto = components["schemas"]["ProxmoxGuestDto"];
export type ProjectDto = components["schemas"]["ProjectDto"];
export type CreateProjectRequest = components["schemas"]["CreateProjectRequest"];
export type QuotaSummaryDto = components["schemas"]["QuotaSummaryDto"];
export type UpdateQuotaRequest = components["schemas"]["UpdateQuotaRequest"];
export type ReserveQuotaTestRequest = components["schemas"]["ReserveQuotaTestRequest"];
export type ReserveQuotaTestResponse = components["schemas"]["ReserveQuotaTestResponse"];
export type TaskDto = components["schemas"]["TaskDto"];
export type TaskEventDto = components["schemas"]["TaskEventDto"];
export type AuditEventDto = components["schemas"]["AuditEventDto"];
export type AiProviderStatusDto = components["schemas"]["AiProviderStatusDto"];
export type AiChatRequest = components["schemas"]["AiChatRequest"];
export type AiChatResponse = components["schemas"]["AiChatResponse"];
export type AiConversationDto = components["schemas"]["AiConversationDto"];
export type ClusterCatalogDto = components["schemas"]["ClusterCatalogDto"];
export type ProvisioningStatusDto = components["schemas"]["ProvisioningStatusDto"];
export type ManagedResourceDto = components["schemas"]["ManagedResourceDto"];
export type CreateResourceRequest = components["schemas"]["CreateResourceRequest"];
export type ResourceActionRequest = components["schemas"]["ResourceActionRequest"];
export type ApprovalDto = components["schemas"]["ApprovalDto"];
export type ProposeResourceResponse = components["schemas"]["ProposeResourceResponse"];
export type ApproveExecutionResponse = components["schemas"]["ApproveExecutionResponse"];

export class ApiClientError extends Error {
  constructor(
    public status: number,
    public code: string,
    message: string,
  ) {
    super(message);
  }
}

let cachedCsrfToken: string | null = null;

export function setCsrfToken(token: string | null) {
  cachedCsrfToken = token;
}

async function request<T>(path: string, init: RequestInit = {}): Promise<T> {
  const headers = new Headers(init.headers);
  if (init.body && !headers.has("Content-Type")) {
    headers.set("Content-Type", "application/json");
  }
  const method = (init.method || "GET").toUpperCase();
  if (cachedCsrfToken && !["GET", "HEAD", "OPTIONS"].includes(method)) {
    headers.set("X-CSRF-Token", cachedCsrfToken);
  }

  const res = await fetch(path, {
    ...init,
    headers,
    credentials: "include",
    cache: "no-store",
  });

  if (res.status === 204) {
    return undefined as T;
  }

  const text = await res.text();
  const data = text ? JSON.parse(text) : null;

  if (!res.ok) {
    throw new ApiClientError(
      res.status,
      data?.code || "http_error",
      data?.message || `HTTP ${res.status}`,
    );
  }
  return data as T;
}

export const api = {
  health: () => request<HealthResponse>("/api/v1/health"),
  authConfig: () => request<AuthConfigResponse>("/api/v1/auth/config"),
  me: async () => {
    const me = await request<MeResponse>("/api/v1/me");
    setCsrfToken(me.csrf_token);
    return me;
  },
  devLogin: async (email?: string, display_name?: string, role?: string) => {
    const me = await request<MeResponse>("/api/v1/auth/dev-login", {
      method: "POST",
      body: JSON.stringify({ email, display_name, role }),
    });
    setCsrfToken(me.csrf_token);
    return me;
  },
  logout: async () => {
    await request<void>("/api/v1/auth/logout", { method: "POST" });
    setCsrfToken(null);
  },
  clusterOverview: () => request<ClusterOverviewDto>("/api/v1/cluster/overview"),
  listLiveResources: () => request<ProxmoxGuestDto[]>("/api/v1/resources/live"),
  listUsers: () => request<TenantUserDto[]>("/api/v1/admin/users"),
  listUserProjects: (userId: string) =>
    request<UserProjectAccessDto[]>(`/api/v1/admin/users/${userId}/projects`),
  grantProjectAccess: (projectId: string, userId: string) =>
    request<void>(`/api/v1/projects/${projectId}/members/${userId}`, { method: "PUT" }),
  revokeProjectAccess: (projectId: string, userId: string) =>
    request<void>(`/api/v1/projects/${projectId}/members/${userId}`, { method: "DELETE" }),
  updateUserRole: (userId: string, role: "admin" | "user") =>
    request<TenantUserDto>(`/api/v1/admin/users/${userId}/role`, {
      method: "PUT",
      body: JSON.stringify({ role }),
    }),
  updateUserStatus: (userId: string, status: "active" | "disabled") =>
    request<TenantUserDto>(`/api/v1/admin/users/${userId}/status`, {
      method: "PUT",
      body: JSON.stringify({ status }),
    }),
  getUserQuotas: (userId: string) =>
    request<QuotaSummaryDto>(`/api/v1/admin/users/${userId}/quotas`),
  updateUserQuotas: (userId: string, body: UpdateQuotaRequest) =>
    request<QuotaSummaryDto>(`/api/v1/admin/users/${userId}/quotas`, {
      method: "PUT",
      body: JSON.stringify(body),
    }),
  clusterCatalog: () => request<ClusterCatalogDto>("/api/v1/cluster/catalog"),
  provisioningStatus: () => request<ProvisioningStatusDto>("/api/v1/provisioning/status"),
  syncCluster: () => request<TaskDto>("/api/v1/cluster/sync", { method: "POST" }),
  listResources: () => request<ManagedResourceDto[]>("/api/v1/resources"),
  proposeResource: (projectId: string, body: CreateResourceRequest) =>
    request<ProposeResourceResponse>(`/api/v1/projects/${projectId}/resources`, {
      method: "POST",
      body: JSON.stringify(body),
    }),
  proposeResourceAction: (resourceId: string, body: ResourceActionRequest) =>
    request<ApprovalDto>(`/api/v1/resources/${resourceId}/actions`, {
      method: "POST",
      body: JSON.stringify(body),
    }),
  listApprovals: () => request<ApprovalDto[]>("/api/v1/approvals"),
  planApproval: (approvalId: string) =>
    request<TaskDto>(`/api/v1/approvals/${approvalId}/plan`, { method: "POST" }),
  approveApproval: (approvalId: string, note = "", planTaskId?: string | null) =>
    request<ApproveExecutionResponse>(`/api/v1/approvals/${approvalId}/approve`, {
      method: "POST",
      body: JSON.stringify({ note, plan_task_id: planTaskId }),
    }),
  rejectApproval: (approvalId: string, note = "") =>
    request<ApprovalDto>(`/api/v1/approvals/${approvalId}/reject`, {
      method: "POST",
      body: JSON.stringify({ note }),
    }),
  listProjects: () => request<ProjectDto[]>("/api/v1/projects"),
  createProject: (body: CreateProjectRequest) =>
    request<ProjectDto>("/api/v1/projects", {
      method: "POST",
      body: JSON.stringify(body),
    }),
  getQuotas: () => request<QuotaSummaryDto>("/api/v1/quotas"),
  updateQuotas: (body: UpdateQuotaRequest) =>
    request<QuotaSummaryDto>("/api/v1/admin/quotas", {
      method: "PUT",
      body: JSON.stringify(body),
    }),
  reserveQuotaTest: (projectId: string, body: ReserveQuotaTestRequest) =>
    request<ReserveQuotaTestResponse>(`/api/v1/projects/${projectId}/quotas/reserve-test`, {
      method: "POST",
      body: JSON.stringify(body),
    }),
  listTasks: () => request<TaskDto[]>("/api/v1/tasks"),
  getTask: (taskId: string) => request<TaskDto>(`/api/v1/tasks/${taskId}`),
  mcpOAuthConnections: () => request<components["schemas"]["McpOAuthConnectionsDto"]>("/api/v1/mcp/oauth/connections"),
  revokeMcpOAuth: (id: string) => request<void>(`/api/v1/mcp/oauth/connections/${id}`, { method: "DELETE" }),
  mcpTokenStatus: () => request<components["schemas"]["McpTokenStatusDto"]>("/api/v1/mcp/token"),
  issueMcpToken: () => request<components["schemas"]["McpTokenIssuedDto"]>("/api/v1/mcp/token", { method: "POST" }),
  issueMcpProposalToken: () => request<components["schemas"]["McpTokenIssuedDto"]>("/api/v1/mcp/token/proposals", { method: "POST" }),
  revokeMcpToken: () => request<void>("/api/v1/mcp/token", { method: "DELETE" }),
  listAiProviders: () => request<AiProviderStatusDto[]>("/api/v1/ai/providers"),
  listAiConversations: () => request<AiConversationDto[]>("/api/v1/ai/conversations"),
  aiChat: (body: AiChatRequest) =>
    request<AiChatResponse>("/api/v1/ai/chat", {
      method: "POST",
      body: JSON.stringify(body),
    }),
  listAudit: () => request<AuditEventDto[]>("/api/v1/audit"),
};

export function formatBytes(bytes?: number | null): string {
  if (bytes == null || !Number.isFinite(bytes)) return "—";
  const units = ["B", "KiB", "MiB", "GiB", "TiB"];
  let value = bytes;
  let i = 0;
  while (value >= 1024 && i < units.length - 1) {
    value /= 1024;
    i += 1;
  }
  return `${value.toFixed(value >= 100 || i === 0 ? 0 : 1)} ${units[i]}`;
}
