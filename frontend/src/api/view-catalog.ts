import { queryOptions, useInfiniteQuery, useQuery, useQueryClient } from '@tanstack/react-query'
import { writeProjectCatalogSelection, type ViewSelection } from '@pdlc/ui/lib'
import { api } from './client'
import type { components } from './schema'

import type { SpaceViewCatalogQuery, ViewCatalogQuery } from '@pdlc/ui/ui'
type ViewProjectPage = components['schemas']['ViewProjectPage']
type PlatformSpacePage = components['schemas']['VisibleSpaceCatalogV2']

export const projectReference = (project: components['schemas']['ProjectRef']) =>
  project.tracker_instance_id + '/' + project.project_id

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
    value: projectReference(project),
    label: name,
    detail: key,
    projectKey: key,
  })) ?? []

export function readViewProjects(query: ViewCatalogQuery, view: ViewSelection, signal: AbortSignal) {
  return api<ViewProjectPage>('/view-projects?' + catalogQuery(query, 'q', view), { signal })
}

function viewProjectsQuery(query: ViewCatalogQuery, view: ViewSelection | null) {
  return queryOptions({
    queryKey: ['view-projects', query, view],
    enabled: view !== null,
    retry: false,
    queryFn: ({ signal }) => readViewProjects(query, view!, signal),
  })
}

export function useViewProjects(query: ViewCatalogQuery, view: ViewSelection | null) {
  return useQuery(viewProjectsQuery(query, view))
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

export function useProjectNavigation(view: ViewSelection | null) {
  const client = useQueryClient()
  return useInfiniteQuery({
    queryKey: ['project-navigation', view],
    enabled: view !== null,
    retry: false,
    initialPageParam: 0,
    queryFn: ({ pageParam }) =>
      client.fetchQuery(viewProjectsQuery({ limit: 10, offset: pageParam, q: '' }, view)),
    getNextPageParam: ({ total, items }, _pages, offset) => {
      const next = offset + items.length
      return next > offset && next < total ? next : undefined
    },
  })
}
