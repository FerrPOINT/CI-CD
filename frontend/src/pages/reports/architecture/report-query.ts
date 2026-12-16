import { useEffect } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { ApiError, api } from "@/api/client";
import { sessionRevision } from "@/api/auth";
import { reportVersion } from "./report";

export function useSnapshotReport(project: string, scan: string, repository: string, commit: string, enabled: boolean) {
  const revision = sessionRevision();
  const cache = useQueryClient();
  const report = useQuery({
    queryKey: ["architecture-report", revision, project, scan, repository, commit],
    queryFn: async ({ signal }) => {
      const report = reportVersion(await api<unknown>(
        `/projects/${project}/reports/architecture/scans/${scan}/repositories/${repository}`, { signal },
      ));
      if (report.input.repository_id !== repository || report.input.commit !== commit) {
        throw new Error("Architecture report does not match the selected snapshot input");
      }
      return report;
    },
    enabled, retry: false, gcTime: 0,
  });
  useEffect(() => {
    if (report.error instanceof ApiError && (report.error.status === 403 || report.error.status === 404)) {
      void cache.invalidateQueries({ queryKey: ["architecture-snapshot", revision, project] });
    }
  }, [report.error, cache, revision, project]);
  return report;
}
