import { useQuery } from '@tanstack/react-query'
import { writeProjectCatalogSelection, type ViewSelection } from '@pdlc/ui/lib'
import { api } from './client'
import type { components } from './schema'

import type { SpaceViewCatalogQuery, ViewCatalogQuery } from '@pdlc/ui/ui'
type ViewProjectPage = components['schemas']['ViewProjectPage']
type PlatformSpacePage = components['schemas']['VisibleSpaceCatalogV2']
type WorkspacePage = components['schemas']['WorkspaceSpacePage']

function catalogQuery(query: ViewCatalogQuery, name: 'q' | 'search', selection: ViewSelection) {
  const params = new URLSearchParams({
    limit: String(query.limit),
    offset: String(query.offset),
    [name]: query.q,
  })
  return writeProjectCatalogSelection(params, selection)
}

export const viewProjectOptions = (page?: ViewProjectPage) =>
  page?.items.map(({ project, name, key }) => ({
    value: project.tracker_instance_id + '/' + project.project_id,
    label: name,
    detail: key,
    projectKey: key,
  })) ?? []

export function readViewProjects(query: ViewCatalogQuery, view: ViewSelection, signal: AbortSignal) {
  return api<ViewProjectPage>('/view-projects?' + catalogQuery(query, 'q', view), { signal })
}

export function useViewProjects(query: ViewCatalogQuery, view: ViewSelection | null) {
  return useQuery({
    queryKey: ['view-projects', query, view],
    enabled: view !== null,
    retry: false,
    queryFn: ({ signal }) => readViewProjects(query, view!, signal),
  })
}

export function useViewSpaces(query: SpaceViewCatalogQuery, enabled = true) {
  const params = new URLSearchParams({ limit: String(query.limit), offset: String(query.offset), q: query.q })
  if (query.view_spaces !== undefined) params.set('view_spaces', query.view_spaces)
  return useQuery({
    queryKey: ['platform-spaces', query],
    enabled,
    retry: false,
    queryFn: ({ signal }) => api<PlatformSpacePage>('/view-spaces?' + params, { signal }),
  })
}

export function useWorkspaceNavigationPage(query: ViewCatalogQuery, view: ViewSelection | null) {
  return useQuery({
    queryKey: ['view-spaces', query, view],
    enabled: view !== null,
    retry: false,
    queryFn: ({ signal }) => {
      const params = catalogQuery(query, 'search', view!)
      params.set('include_metrics', 'false')
      return api<WorkspacePage>('/workspace-spaces?' + params, { signal })
    },
  })
}
