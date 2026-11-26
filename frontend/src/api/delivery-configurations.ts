import { useQuery } from "@tanstack/react-query";
import { transportViewSelection, type NamespaceLocation } from "@pdlc/ui/lib";
import { api } from "./client";
import type { operations } from "./schema";

export type Configuration =
  operations["forge_delivery_get"]["responses"][200]["content"]["application/json"];
type ConfigurationPage =
  operations["forge_delivery_list"]["responses"][200]["content"]["application/json"];

export const configurationKeys = {
  lists: ["delivery-configurations"] as const,
  details: ["delivery-config"] as const,
};

export function readConfiguration(id: string, signal?: AbortSignal) {
  return api<Configuration>(`/delivery-configurations/${encodeURIComponent(id)}`, { signal });
}

export function useConfiguration(id: string | undefined, ref: NamespaceLocation | null) {
  return useQuery({
    queryKey: [...configurationKeys.details, ref?.registry_instance_id, ref?.namespace_id, id],
    enabled: Boolean(id),
    queryFn: ({ signal }) => readConfiguration(id!, signal),
  });
}

export function listConfigurations(
  repositoryId: string | undefined,
  limit: number,
  offset: number,
  search: string,
  view: string,
  signal: AbortSignal,
) {
  const collection = repositoryId
    ? `/catalog/repositories/${encodeURIComponent(repositoryId)}/delivery-configs`
    : "/delivery-configurations";
  const params = new URLSearchParams({
    limit: String(limit),
    offset: String(offset),
    search,
  });
  if (!repositoryId) params.set("unbound", "true");
  return api<ConfigurationPage>(transportViewSelection(`${collection}?${params}`, view), { signal });
}
