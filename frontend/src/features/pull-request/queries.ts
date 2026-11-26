import { useQuery } from "@tanstack/react-query";
import { api, apiRetry } from "@/api/client";
import type { components } from "@/api/schema";

export function usePullReviewContext(
  repositoryId: string | null | undefined,
  number: number | undefined,
) {
  return useQuery({
    queryKey: ["pull-review-context", repositoryId, number],
    queryFn: ({ signal }) => api<components["schemas"]["PullReviewContext"]>(
      `/catalog/repositories/${repositoryId}/pulls/${number}/review-context`,
      { signal },
    ),
    enabled: Boolean(repositoryId && number),
    staleTime: Infinity,
    refetchOnWindowFocus: false,
    retry: apiRetry,
  });
}
