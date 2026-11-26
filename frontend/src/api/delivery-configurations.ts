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

export function useConfigurations(
  repositoryId?: string,
  offset = 0,
  search = "",
  view = "",
) {
  const collection = repositoryId
    ? `/catalog/repositories/${encodeURIComponent(repositoryId)}/delivery-configs`
    : "/delivery-configurations";
  const unbound = repositoryId ? "" : "unbound=true&";
  const path = `${collection}?${unbound}limit=50&offset=${offset}&search=${encodeURIComponent(search)}`;
  return useQuery({
    queryKey: [...configurationKeys.lists, repositoryId, offset, search, view],
    queryFn: ({ signal }) =>
      api<ConfigurationPage>(transportViewSelection(path, view), { signal }),
  });
}
