export type FixturePageOptions = {
  search: string
  status?: string
  anchor: number
  onOffsetChange: (anchor: number) => void
}

export function fixtureResourcePage<Row>(
  state: { data?: Row[]; isLoading: boolean; error: Error | null; refetch?: () => void },
  { search, status, anchor, onOffsetChange }: FixturePageOptions,
  text: (row: Row) => string,
  rowStatus?: (row: Row) => string,
) {
  const size = 20
  const q = search.trim().toLowerCase()
  const matches = (state.data ?? []).filter((row) =>
    text(row).toLowerCase().includes(q) &&
    (!status || status === 'all' || rowStatus?.(row) === status),
  )
  const items = matches.slice(anchor, anchor + size)
  return {
    first: state.isLoading || state.error ? undefined : { items, total: matches.length },
    pending: state.isLoading,
    error: state.error,
    items,
    offset: anchor,
    retry: state.refetch,
    navigation: {
      mobile: false,
      page: anchor / size + 1,
      pageCount: Math.max(1, Math.ceil(matches.length / size)),
      numbered: true,
      onPageChange: (page: number) => onOffsetChange((page - 1) * size),
      loadMore: () => {},
    },
  }
}
