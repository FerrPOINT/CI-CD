import { api } from "@/api/client";
import type { operations } from "@/api/schema";

type AuditLogPage =
  operations["list_audit_log_page"]["responses"][200]["content"]["application/json"];

export function listAuditLog(
  filters: { limit: number; offset: number; action: string; q: string },
  signal: AbortSignal,
) {
  const params = new URLSearchParams({
    limit: String(filters.limit),
    offset: String(filters.offset),
  });
  if (filters.action) params.set("action", filters.action);
  if (filters.q) params.set("q", filters.q);
  return api<AuditLogPage>(`/audit-log/page?${params}`, { signal });
}
