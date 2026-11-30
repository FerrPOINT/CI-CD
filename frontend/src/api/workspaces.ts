import { useQuery } from "@tanstack/react-query";
import { transportViewSelection, type NamespaceLocation } from "@pdlc/ui/lib";
import type { components } from "./schema";
import { api } from "./client";

export type Workspace = components["schemas"]["WorkspaceSpace"];
export const workspaceLocation = (space: Workspace): NamespaceLocation => ({
  registry_instance_id: space.registry_instance_id,
  namespace_id: space.space_id,
});
export type Configuration = components["schemas"]["DeliveryConfig"];
export const workspaceKey = (ref: NamespaceLocation) =>
  `${ref.registry_instance_id}/${ref.namespace_id}`;
export const workspacePath = (ref: NamespaceLocation, section = "") =>
  `/workspaces/${workspaceKey(ref)}${section ? "/" + section : ""}`;

export const workspaceSections = [
  ['', 'Обзор'],
  ['repositories', 'Репозитории'],
  ['syncs', 'Синхронизации'],
  ['pipelines', 'Пайплайны'],
  ['deployments', 'Деплои'],
  ['development-workspaces', 'Рабочие окружения'],
] as const

export function readWorkspaceSection(value: string | undefined) {
  return workspaceSections.find(([section]) => section === (value ?? ''))?.[0]
}

export function projectSpacesPath(section = '') {
  return `/spaces/${section || 'overview'}`
}

export function useWorkspace(ref: NamespaceLocation | null) {
  return useQuery({
    queryKey: ["workspace", ref?.registry_instance_id, ref?.namespace_id],
    enabled: !!ref,
    queryFn: ({ signal }) =>
      api<Workspace>(`/workspace-spaces/${workspaceKey(ref!)}`, { signal }),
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
  const path = repositoryId
    ? `/catalog/repositories/${repositoryId}/delivery-configs`
    : "/delivery-configurations";
  const params = new URLSearchParams({
    limit: String(limit),
    offset: String(offset),
    search,
  });
  if (!repositoryId) params.set("unbound", "true");
  return api<components["schemas"]["ConfigPage"]>(
    transportViewSelection(`${path}?${params}`, view),
    { signal },
  );
}
