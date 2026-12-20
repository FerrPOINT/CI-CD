import { useQuery, useQueryClient } from "@tanstack/react-query";
import { ApiError, api } from "@/api/client";
import { sessionRevision } from "@/api/auth";
import { reportVersion } from "./report";

export function useSnapshotReport(project: string, scan: string, repository: string, commit: string, enabled: boolean) {
  const revision = sessionRevision();
  const cache = useQueryClient();
  return useQuery({
    queryKey: ["architecture-report", revision, project, scan, repository, commit],
    queryFn: async ({ signal }) => {
      const response = await api<unknown>(
        `/projects/${project}/reports/architecture/scans/${scan}/repositories/${repository}`, { signal },
      ).catch((error: unknown) => {
        if (error instanceof ApiError && (error.status === 403 || error.status === 404)) {
          // Remove the cached snapshot while the overview rechecks access.
          void cache.resetQueries({ queryKey: ["architecture-snapshot", revision, project] });
        }
        throw error;
      });
      const report = reportVersion(response);
      if (report.input.repository_id !== repository || report.input.commit !== commit) {
        throw new Error("Architecture report does not match the selected snapshot input");
      }
      return report;
    },
    enabled, retry: false, gcTime: 0,
  });
}
