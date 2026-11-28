import { useQuery } from "@tanstack/react-query";
import { api } from "@/api/client";
import type { operations } from "@/api/schema";

export type ProjectReport =
  operations["project_report"]["responses"][200]["content"]["application/json"];

export function useProjectReport(projectId: string | undefined) {
  return useQuery({
    queryKey: ["report", projectId ?? ""],
    queryFn: () => api<ProjectReport>(`/projects/${projectId}/reports/summary`),
    enabled: Boolean(projectId),
  });
}
