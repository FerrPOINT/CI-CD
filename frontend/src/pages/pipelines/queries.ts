import { transportViewSelection } from "@pdlc/ui/lib";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useRef } from "react";
import { api } from "@/api/client";
import { invalidateExecutionViews, pipelineListKey } from "@/api/execution-cache";
import type { Pipeline, PipelineDetail } from "@/api/types";

function projectPipelinesKey(projectId: string | undefined) {
  return [...pipelineListKey, projectId ?? ""] as const;
}

export function usePipelines(
  projectId: string | undefined,
  page = 0,
  pageSize = 20,
  view = "",
) {
  return useQuery({
    queryKey: [...projectPipelinesKey(projectId), page, pageSize, view],
    queryFn: ({ signal }) => {
      const path = `/projects/${projectId}/pipelines?limit=${pageSize + 1}&offset=${page * pageSize}`;
      return api<Pipeline[]>(transportViewSelection(path, view), { signal });
    },
    enabled: !!projectId,
    refetchInterval: (query) =>
      query.state.data?.some(
        (pipeline) => pipeline.status === "queued" || pipeline.status === "running",
      )
        ? 3000
        : false,
  });
}

export function useTriggerPipeline(projectId: string | undefined) {
  const qc = useQueryClient();
  const idempotencyKeyRef = useRef<string | null>(null);
  return useMutation({
    mutationFn: (gitRef: string) => {
      idempotencyKeyRef.current ??= crypto.randomUUID();
      return api<PipelineDetail>(`/projects/${projectId}/pipelines`, {
        method: "POST",
        headers: { "Idempotency-Key": idempotencyKeyRef.current },
        body: JSON.stringify({ git_ref: gitRef }),
      });
    },
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: projectPipelinesKey(projectId) });
      invalidateExecutionViews(qc);
    },
    onSettled: () => {
      idempotencyKeyRef.current = null;
    },
  });
}
