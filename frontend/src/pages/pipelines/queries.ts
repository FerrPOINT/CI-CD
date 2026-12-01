import { transportViewSelection } from "@pdlc/ui/lib";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useRef } from "react";
import { api } from "@/api/client";
import { invalidateExecutionViews, pipelineListKey } from "@/api/execution-cache";
import type { Pipeline, PipelineDetail, ResourcePage } from "@/api/types";

export function projectPipelinesKey(projectId: string | undefined) {
  return [...pipelineListKey, projectId ?? ""] as const;
}

export function listPipelines(
  projectId: string,
  limit: number,
  offset: number,
  view: string,
  signal: AbortSignal,
) {
  const params = new URLSearchParams({
    limit: String(limit),
    offset: String(offset),
  });
  const path = `/projects/${encodeURIComponent(projectId)}/pipelines?${params}`;
  return api<ResourcePage<Pipeline>>(transportViewSelection(path, view), { signal });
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
