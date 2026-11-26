import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { api } from "@/api/client";
import type { operations } from "@/api/schema";

type AuditLogPage =
  operations["list_audit_log_page"]["responses"][200]["content"]["application/json"];

export function useAuditLog(filters?: { action?: string; q?: string; limit?: number; offset?: number }) {
  return useQuery({
    queryKey: [
      "audit-log",
      filters?.action ?? 'all',
      filters?.q ?? '',
      filters?.limit ?? 20,
      filters?.offset ?? 0,
    ],
    queryFn: () => {
      const params = new URLSearchParams({
        limit: String(filters?.limit ?? 20),
        offset: String(filters?.offset ?? 0),
      })
      if (filters?.action) params.set('action', filters.action)
      if (filters?.q) params.set('q', filters.q)
      return api<AuditLogPage>(`/audit-log/page?${params.toString()}`)
    },
    placeholderData: keepPreviousData,
  })
}
