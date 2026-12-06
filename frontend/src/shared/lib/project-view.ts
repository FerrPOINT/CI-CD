import { readViewSelection, transportViewSelection, writeProjectCatalogSelection } from '@pdlc/ui/lib'

/** Project identity belongs to the resource URL, while the header owns view selection. */
export function readProjectView(search: string, space?: string) {
  const view = transportViewSelection('/', search).slice(2)
  const projects = new URLSearchParams(search).getAll('project')
  if (!projects.length) return { ok: true, project: null, view } as const

  const ref = readViewSelection(new URLSearchParams({ view_projects: projects[0] }))
  const selection = readViewSelection(view)
  const project = ref.ok && ref.selection.projects?.length === 1
    ? ref.selection.projects[0]
    : null
  if (projects.length !== 1 || projects[0].includes(',') || !project || !selection.ok) {
    return { ok: false } as const
  }
  const { spaces, projects: selectedProjects } = selection.selection
  if ((selectedProjects !== null && !selectedProjects.includes(project)) ||
      (space && spaces !== null && !spaces.includes(space))) return { ok: false } as const
  return {
    ok: true,
    project,
    view: writeProjectCatalogSelection('', {
      spaces: space ? [space] : spaces,
      projects: [project],
    }).toString(),
  } as const
}

export function projectViewPath(path: string, search: string, project: string | null) {
  const destination = transportViewSelection(path, search)
  if (!project) return destination
  const url = new URL(destination, 'https://relative.invalid')
  url.searchParams.set('project', project)
  return url.pathname + url.search + url.hash
}
