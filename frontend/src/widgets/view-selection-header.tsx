import {
  EXACT_VIEW_PAGE,
  ViewSelectionHeader,
  selectedSpaceOptions,
  useViewSelectionHeader,
} from '@pdlc/ui/ui'
import {
  readViewProjects,
  useViewProjects,
  useViewSpaces,
  viewProjectOptions,
  viewSpaceOptions,
} from '@/api/view-catalog'

export function ForgeViewSelection() {
  const state = useViewSelectionHeader(async (selection, signal) =>
    viewProjectOptions(await readViewProjects(EXACT_VIEW_PAGE, selection, signal)).map(({ value }) => value),
    ['repository_offset', 'runs_offset', 'run_id', 'refs_offset', 'select_offset'],
  )
  const { selection } = state
  const spaces = useViewSpaces(state.spaceQuery)
  const projects = useViewProjects(state.projectQuery, selection && { ...selection, projects: null })
  const selectedProjects = useViewProjects(EXACT_VIEW_PAGE, selection?.projects?.length ? selection : null)

  return (
    <ViewSelectionHeader
      state={state}
      spaces={{
        options: viewSpaceOptions(spaces.isError ? undefined : spaces.data),
        selectedOptions: selectedSpaceOptions(spaces.isError ? undefined : spaces.data?.selected_spaces),
        total: spaces.data?.total,
        loading: spaces.isPending,
        failed: spaces.isError,
        retry: spaces.refetch,
      }}
      projects={{
        options: viewProjectOptions(projects.isError ? undefined : projects.data),
        total: projects.data?.total,
        loading: projects.isPending,
        failed: projects.isError,
        retry: projects.refetch,
      }}
      selectedProjects={selection?.projects?.length ? {
        options: viewProjectOptions(selectedProjects.isError ? undefined : selectedProjects.data),
        total: selectedProjects.data?.total,
        loading: selectedProjects.isPending,
        failed: selectedProjects.isError,
        retry: selectedProjects.refetch,
      } : undefined}
    />
  )
}
