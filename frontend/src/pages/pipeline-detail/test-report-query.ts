import { useQuery } from "@tanstack/react-query";
import { api } from "@/api/client";
import type { operations } from "@/api/schema";

type TestReports =
  operations["get_test_report"]["responses"][200]["content"]["application/json"];

export function useTestReport(jobId: string | undefined) {
  return useQuery({
    queryKey: ["test-report", jobId ?? ""],
    queryFn: () => api<TestReports>(`/jobs/${jobId}/test-report`),
    enabled: !!jobId,
  });
}
