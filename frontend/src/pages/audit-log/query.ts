import { api } from "@/api/client";
import type { operations } from "@/api/schema";

export type AuditLogPage =
  operations["list_audit_log_page"]["responses"][200]["content"]["application/json"];

export function listAuditLog(
  filters: { limit: number; offset: number; action: string; q: string; cursor?: string },
  signal: AbortSignal,
) {
  const params = new URLSearchParams({
    limit: String(filters.limit),
  });
  if (filters.cursor) params.set("cursor", filters.cursor);
  else params.set("offset", String(filters.offset));
  if (filters.action) params.set("action", filters.action);
  if (filters.q) params.set("q", filters.q);
  return api<AuditLogPage>(`/audit-log/page?${params}`, { signal });
}
