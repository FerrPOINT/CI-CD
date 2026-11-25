import { useQuery } from '@tanstack/react-query'
import { transportViewSelection, type NamespaceLocation } from '@pdlc/ui/lib'
import type { components } from './schema'
import { api } from './client'

export type Workspace = components['schemas']['WorkspaceSpace']
export const workspaceLocation = (space: Workspace): NamespaceLocation => ({
  registry_instance_id: space.registry_instance_id,
  namespace_id: space.space_id,
})
export type Configuration = components['schemas']['DeliveryConfig']
export const workspaceKey = (ref: NamespaceLocation) =>
  `${ref.registry_instance_id}/${ref.namespace_id}`
export const workspacePath = (ref: NamespaceLocation, section = '') =>
  `/workspaces/${workspaceKey(ref)}${section ? '/' + section : ''}`
export function useWorkspace(ref: NamespaceLocation | null) {
  return useQuery({
    queryKey: ['workspace', ref?.registry_instance_id, ref?.namespace_id],
    enabled: !!ref,
    queryFn: ({ signal }) =>
      api<Workspace>(`/workspace-spaces/${workspaceKey(ref!)}`, { signal }),
  })
}
export function useConfigurations(
  repositoryId?: string,
  offset = 0,
  search = '',
  view = '',
) {
  return useQuery({
    queryKey: ['delivery-configurations', repositoryId, offset, search, view],
    queryFn: ({ signal }) =>
      api<components['schemas']['ConfigPage']>(
        transportViewSelection(`${repositoryId ? '/catalog/repositories/' + repositoryId + '/delivery-configs' : '/delivery-configurations?unbound=true'}${repositoryId ? '?' : '&'}limit=50&offset=${offset}&search=${encodeURIComponent(search)}`, view),
        { signal },
      ),
  })
}
