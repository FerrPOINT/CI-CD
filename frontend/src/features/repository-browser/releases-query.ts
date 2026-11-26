import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api } from "@/api/client";
import type { operations } from "@/api/schema";

export type Release =
  operations["get_release"]["responses"][200]["content"]["application/json"];
type CreateRelease =
  operations["create_release"]["requestBody"]["content"]["application/json"];

function releaseKey(repo: string) {
  return ["releases", repo] as const;
}

function releasePath(repo: string) {
  return `/repos/${encodeURIComponent(repo)}/releases`;
}

export function useReleases(repo: string) {
  return useQuery({
    queryKey: releaseKey(repo),
    queryFn: () => api<Release[]>(releasePath(repo)),
    enabled: Boolean(repo),
  });
}

export function useCreateRelease(repo: string) {
  const client = useQueryClient();
  return useMutation({
    mutationFn: (input: CreateRelease) => api<Release>(releasePath(repo), {
      method: "POST",
      body: JSON.stringify(input),
    }),
    onSuccess: () => client.invalidateQueries({ queryKey: releaseKey(repo) }),
  });
}

export function useDeleteRelease(repo: string) {
  const client = useQueryClient();
  return useMutation({
    mutationFn: (tag: string) => api<{ deleted: string }>(
      `${releasePath(repo)}/${encodeURIComponent(tag)}`,
      { method: "DELETE" },
    ),
    onSuccess: () => client.invalidateQueries({ queryKey: releaseKey(repo) }),
  });
}
