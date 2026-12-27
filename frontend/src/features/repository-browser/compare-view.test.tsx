import { QueryClient, QueryClientProvider } from "@tanstack/react-query"
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { NamespaceLink as Link } from '@pdlc/ui/ui'
import { MemoryRouter, Route, Routes, useLocation } from 'react-router'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { CompareView } from './compare-view'
import type { ChangedFile } from '@/api/types'

const mocks = vi.hoisted(() => ({
  comparison: vi.fn(),
  files: vi.fn(),
  commits: vi.fn().mockResolvedValue({items:[],total:0}),
  refs: vi.fn(),
  refetch: vi.fn(),
  refetchRefs: vi.fn(),
}))

vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}))
vi.mock('@/api/hooks', () => ({
  useRepositoryComparison: mocks.comparison,
  readComparisonFiles: mocks.files,
  listComparisonCommits: mocks.commits,
  useRepositoryRefs: mocks.refs,
}))

function CurrentQuery() {
  return <span data-testid="current-query">{useLocation().search}</span>
}

function setup(
  path = '/catalog/repositories/platform',
  options: { comparison?: unknown; files?: ChangedFile[]; error?: Error; refsError?: Error } = {},
) {
  const files = options.files ?? []
  mocks.files.mockResolvedValue({ items: files.map((file) => ({ ...file, id: file.path })), total: files.length })
  mocks.comparison.mockReturnValue({
    data: options.comparison,
    isLoading: false,
    error: options.error ?? null,
    refetch: mocks.refetch,
  })
  mocks.refs.mockReturnValue({
    data: {
      items: [
        { name: 'main', kind:'branch', sha: 'a', target: '' },
        { name: 'feature/cache', kind:'branch', sha: 'b', target: '' },
      ],
      total: 2,
    },
    isLoading: false,
    error: options.refsError ?? null,
    refetch: mocks.refetchRefs,
  })
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
    <MemoryRouter initialEntries={[path]}>
      <CurrentQuery />
      <Link to="/catalog/repositories/platform?from=release%2F1&to=feature%2Fcache">
        Switch comparison
      </Link>
      <Routes>
        <Route path="/catalog/repositories/:id" element={<CompareView repo="platform" fileHref={(sha, path) => `/catalog/repositories/platform?ref=${sha}&file=${path}`} commitHref={(sha) => `/catalog/repositories/platform?tab=commits&commit=${sha}`} />} />
      </Routes>
    </MemoryRouter>
    </QueryClientProvider>,
  )
}

afterEach(() => vi.clearAllMocks())

describe('CompareView', () => {
  it('starts without fabricated refs and waits for an explicit comparison', () => {
    setup()
    expect(mocks.refs).toHaveBeenCalledWith('platform', {
      limit: 50,
      search: '',
    })
    expect(screen.getByLabelText('compare.baseRef')).toHaveValue('')
    expect(screen.getByLabelText('compare.headRef')).toHaveValue('')
    expect(screen.getByRole('status')).toHaveTextContent('compare.chooseRefs')
    expect(mocks.comparison).toHaveBeenCalledWith('platform', '', '')
  })

  it('prevents comparing the same ref and synchronizes inputs after URL navigation', async () => {
    setup()
    const form = screen.getByRole('form', { name: 'compare.title' })
    fireEvent.change(screen.getByLabelText('compare.baseRef'), {
      target: { value: 'main' },
    })
    fireEvent.change(screen.getByLabelText('compare.headRef'), {
      target: { value: 'main' },
    })
    expect(within(form).getByRole('button', { name: 'compare.compareAction' })).toBeDisabled()
    expect(screen.getByRole('alert')).toHaveTextContent('compare.refsMustDiffer')
    fireEvent.click(screen.getByRole('link', { name: 'Switch comparison' }))
    await waitFor(() => expect(screen.getByLabelText('compare.baseRef')).toHaveValue('release/1'))
    expect(screen.getByLabelText('compare.headRef')).toHaveValue('feature/cache')
    expect(mocks.comparison).toHaveBeenLastCalledWith('platform', 'release/1', 'feature/cache')
  })

  it('updates the compared refs without dropping the active PDLC view', () => {
    setup('/catalog/repositories/platform?view_spaces=all&view_projects=none')
    fireEvent.change(screen.getByLabelText('compare.baseRef'), { target: { value: 'main' } })
    fireEvent.change(screen.getByLabelText('compare.headRef'), { target: { value: 'feature/cache' } })
    fireEvent.submit(screen.getByRole('form', { name: 'compare.title' }))
    const query = new URLSearchParams(screen.getByTestId('current-query').textContent ?? '')
    expect(Object.fromEntries(query)).toEqual({
      view_spaces: 'all',
      view_projects: 'none',
      from: 'main',
      to: 'feature/cache',
    })
  })

  it('shows accurate status and a binary marker instead of invented line counts', async () => {
    setup('/catalog/repositories/platform?from=main&to=feature%2Fcache', {
      comparison: {
        head: 'b'.repeat(40),
        merge_base: 'a'.repeat(40),
        patch: '+new line',
        patch_truncated: true,
        total: 3,
        additions: 1,
        deletions: 3,
        has_text: true,
      },
      files: [
        {
          path: 'new.txt',
          status: 'added',
          additions: 1,
          deletions: 0,
          binary: false,
        },
        {
          path: 'old.txt',
          status: 'deleted',
          additions: 0,
          deletions: 3,
          binary: false,
        },
        {
          path: 'image.png',
          status: 'modified',
          additions: 0,
          deletions: 0,
          binary: true,
        },
      ],
    })
    fireEvent.click(screen.getByRole('button', {name:'compare.filesChanged (3)'}))
    await screen.findByText('new.txt')
    expect(mocks.files).toHaveBeenCalledWith('platform', expect.objectContaining({
      merge_base: 'a'.repeat(40),
      head: 'b'.repeat(40),
    }), expect.any(Number), 0, expect.any(AbortSignal))
    const files = screen.getByRole('list')
    expect(within(files).getByText('compare.status_added')).toBeInTheDocument()
    expect(within(files).getByText('compare.status_deleted')).toBeInTheDocument()
    for (const [status, tone] of [
      ['added', 'success'],
      ['modified', 'warning'],
      ['deleted', 'danger'],
    ]) {
      expect(within(files).getByText(`compare.status_${status}`)).toHaveAttribute('data-tone', tone)
    }
    expect(within(files).getByText('compare.binaryFile')).toBeInTheDocument()
    expect(within(files).getByText('image.png').closest('li')).not.toHaveTextContent('+0')
    expect(screen.getByRole('status')).toHaveTextContent('compare.patchTruncated')
    expect(screen.getByLabelText('compare.patch')).toHaveAttribute('tabindex', '0')
  })

  it('offers retry for comparison and ref-suggestion failures without blocking manual entry', () => {
    setup('/catalog/repositories/platform?from=main&to=feature%2Fcache', {
      error: new Error('Unavailable'),
      refsError: new Error('Refs unavailable'),
    })
    expect(screen.getAllByRole('alert')).toHaveLength(2)
    expect(screen.getByLabelText('compare.baseRef')).not.toBeDisabled()
    const retries = screen.getAllByRole('button', { name: 'common.retry' })
    fireEvent.click(retries[0])
    fireEvent.click(retries[1])
    expect(mocks.refetchRefs).toHaveBeenCalled()
    expect(mocks.refetch).toHaveBeenCalled()
  })
})
