import type { AgentSessionEvent, AuditRecord } from "@/api/types";
import { get, limitOffsetQuery } from "@/api/client";

export const auditEndpoints = {
  // ── Audit log ─────────────────────────────────────────────────────────────

  audit: (params?: {
    limit?: number;
    agent_id?: string;
    status?: string;
  }): Promise<{ rows: AuditRecord[] }> => {
    const q = new URLSearchParams();
    q.set("limit", String(params?.limit ?? 500));
    if (params?.agent_id) q.set("agent_id", params.agent_id);
    if (params?.status) q.set("status", params.status);
    return get(`/audit?${q.toString()}`);
  },

  /** Connections, newest first. A server that does not know `agentId` answers for every device. */
  agentSessionsAll: ({ agentId, ...page }: { limit?: number; agentId?: string } = {}): Promise<{
    rows: AgentSessionEvent[];
  }> => {
    const query = limitOffsetQuery(page);
    const agent = agentId ? `${query ? "&" : "?"}agent_id=${encodeURIComponent(agentId)}` : "";
    return get(`/agent-sessions${query}${agent}`);
  },
};
