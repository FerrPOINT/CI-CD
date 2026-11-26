import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from '@testing-library/react'
import { createMemoryRouter, RouterProvider } from 'react-router'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { toast } from '@pdlc/ui/ui'
import type { SecretMetadata } from '@/api/types'
import { fixtureResourcePage, type FixturePageOptions } from '@/test/resource-page'
import { SecretsPage } from './index'

const mocks = vi.hoisted(() => ({
  useSecrets: vi.fn(),
  upsert: vi.fn(),
  remove: vi.fn(),
  refetch: vi.fn(),
  upsertPending: false,
  removePending: false,
}))

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (
      key: string,
      options?: { name?: string; count?: number; total?: number },
    ) =>
      options?.name
        ? `${key} ${options.name}`
        : options?.count !== undefined
          ? `${key} ${options.count}/${options.total}`
          : key,
  }),
}))
vi.mock('@/api/hooks', () => ({
  useSecrets: (_id: string | undefined, options: FixturePageOptions) =>
    fixtureResourcePage<SecretMetadata>(mocks.useSecrets(), options, (row) => row.key),
  useSecretKey: (_id: string | undefined, key: string) => ({
    data: (mocks.useSecrets().data as SecretMetadata[] | undefined)?.some((row) => row.key === key),
    isSuccess: true,
  }),
  useUpsertSecret: () => ({
    mutate: mocks.upsert,
    isPending: mocks.upsertPending,
  }),
  useDeleteSecret: () => ({
    mutate: mocks.remove,
    isPending: mocks.removePending,
  }),
}))
vi.mock('@pdlc/ui/ui', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@pdlc/ui/ui')>()),
  ...(await (() => ({ toast: { success: vi.fn() } }))()),
}))

function secret(index: number) {
  return {
    id: `secret-${index}`,
    project_id: 'project-1',
    key: `SECRET_${String(index).padStart(2, '0')}`,
    created_at: '2026-09-19T00:00:00Z',
    updated_at: '2026-09-20T00:00:00Z',
  }
}

function createRouter() {
  return createMemoryRouter(
    [
      { path: '/projects/:projectId/secrets', element: <SecretsPage /> },
      { path: '*', element: <p>Destination</p> },
    ],
    { initialEntries: ['/projects/project-1/secrets'] },
  )
}

function page(router = createRouter()) {
  return <RouterProvider router={router} />
}

function setup(count: number) {
  mocks.useSecrets.mockReturnValue({
    data: Array.from({ length: count }, (_, index) => secret(index + 1)),
    isLoading: false,
    error: null,
    refetch: mocks.refetch,
  })
  const router = createRouter()
  return { ...render(page(router)), router }
}

afterEach(() => {
  vi.clearAllMocks()
  mocks.upsertPending = false
  mocks.removePending = false
})

describe('SecretsPage', () => {
  it('guards an entered secret without persisting its value and releases after save', async () => {
    const { router } = setup(0)
    fireEvent.click(screen.getByRole('button', { name: 'secrets.add' }))
    fireEvent.change(screen.getByLabelText('secrets.key'), {
      target: { value: 'DRAFT_KEY' },
    })
    fireEvent.change(screen.getByLabelText('secrets.value'), {
      target: { value: 'synthetic-unsaved-value' },
    })
    const unload = new Event('beforeunload', { cancelable: true })
    fireEvent(window, unload)
    expect(unload.defaultPrevented).toBe(true)
    for (const storage of [localStorage, sessionStorage]) {
      const values = Array.from({ length: storage.length }, (_, index) =>
        storage.getItem(storage.key(index)!),
      )
      expect(values.join('\n')).not.toContain('synthetic-unsaved-value')
    }
    await act(async () => {
      await router.navigate('/projects')
    })
    fireEvent.click(
      within(await screen.findByRole('alertdialog')).getByRole('button', {
        name: 'baseUi.leaveStay',
      }),
    )
    expect(screen.getByLabelText('secrets.value')).toHaveValue(
      'synthetic-unsaved-value',
    )
    fireEvent.submit(screen.getByRole('form', { name: 'secrets.add' }))
    act(() => mocks.upsert.mock.calls[0]![1].onSuccess())
    await act(async () => {
      await router.navigate('/projects')
    })
    expect(await screen.findByText('Destination')).toBeVisible()
    expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument()
  })

  it('allows leaving an untouched replacement form and leaving after an explicit cancel', async () => {
    const { router } = setup(1)
    fireEvent.click(
      screen.getByRole('button', { name: 'secrets.replaceFor SECRET_01' }),
    )
    await act(async () => {
      await router.navigate('/projects')
    })
    expect(await screen.findByText('Destination')).toBeVisible()
    expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument()
    await act(async () => {
      await router.navigate('/projects/project-1/secrets')
    })
    fireEvent.click(screen.getByRole('button', { name: 'secrets.add' }))
    fireEvent.change(screen.getByLabelText('secrets.value'), {
      target: { value: 'cancelled-synthetic-value' },
    })
    fireEvent.click(screen.getByRole('button', { name: 'common.cancel' }))
    await act(async () => {
      await router.navigate('/projects')
    })
    await waitFor(() =>
      expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument(),
    )
    expect(screen.getByText('Destination')).toBeVisible()
  })
  it('shows compact searchable pages with touch-sized actions', () => {
    setup(25)

    expect(
      screen.getAllByRole('button', { name: /secrets.deleteFor/ }),
    ).toHaveLength(20)
    expect(
      screen.getByRole('button', { name: 'secrets.deleteFor SECRET_01' }),
    ).toHaveClass('h-10', 'w-10')
    expect(
      screen.getAllByText(/secrets.updated:/)[0]!.closest('time'),
    ).toHaveAttribute('datetime', '2026-09-20T00:00:00Z')
    fireEvent.click(screen.getByRole('button', { name: 'secrets.next' }))
    expect(
      screen.getAllByRole('button', { name: /secrets.deleteFor/ }),
    ).toHaveLength(5)
    fireEvent.change(
      screen.getByRole('searchbox', { name: 'secrets.search' }),
      { target: { value: 'secret_07' } },
    )
    expect(
      screen.getByRole('button', { name: 'secrets.replaceFor SECRET_07' }),
    ).toBeInTheDocument()
    expect(
      screen.queryByRole('navigation', { name: 'secrets.pages' }),
    ).not.toBeInTheDocument()
    fireEvent.change(
      screen.getByRole('searchbox', { name: 'secrets.search' }),
      { target: { value: 'missing' } },
    )
    expect(screen.getByRole('status')).toHaveTextContent('secrets.noMatches')
    expect(screen.queryByText('secrets.empty')).not.toBeInTheDocument()
  })

  it('distinguishes empty inventory from a list error and retries without stale rows', () => {
    const view = setup(0)
    expect(screen.getByText('secrets.empty')).toBeInTheDocument()

    mocks.useSecrets.mockReturnValue({
      data: [secret(1)],
      isLoading: false,
      error: null,
      refetch: mocks.refetch,
    })
    view.rerender(page())
    expect(
      screen.getByRole('button', { name: 'secrets.deleteFor SECRET_01' }),
    ).toBeInTheDocument()
    mocks.useSecrets.mockReturnValue({
      data: [secret(1)],
      isLoading: false,
      error: new Error('raw 500'),
      refetch: mocks.refetch,
    })
    view.rerender(page())
    expect(screen.getByRole('alert')).toHaveTextContent('secrets.loadError')
    expect(
      screen.queryByRole('button', { name: 'secrets.deleteFor SECRET_01' }),
    ).not.toBeInTheDocument()
    fireEvent.click(screen.getByRole('button', { name: 'common.retry' }))
    expect(mocks.refetch).toHaveBeenCalledOnce()
  })

  it('clears an unsaved value on cancel and only closes after a successful save', () => {
    setup(0)
    fireEvent.click(screen.getByRole('button', { name: 'secrets.add' }))
    fireEvent.change(screen.getByLabelText('secrets.key'), {
      target: { value: '  DEPLOY_TOKEN  ' },
    })
    fireEvent.change(screen.getByLabelText('secrets.value'), {
      target: { value: 'private-value' },
    })
    const nativeValue = screen.getByLabelText('secrets.value')
    fireEvent.click(screen.getByRole('button', { name: 'secrets.showValue' }))
    expect(screen.getByLabelText('secrets.value')).toBe(nativeValue)
    expect(screen.getByLabelText('secrets.value')).toHaveValue('private-value')
    expect(mocks.upsert).not.toHaveBeenCalled()
    expect(mocks.remove).not.toHaveBeenCalled()
    expect(screen.getByLabelText('secrets.value')).toHaveAttribute(
      'type',
      'text',
    )
    fireEvent.click(screen.getByRole('button', { name: 'common.cancel' }))
    fireEvent.click(screen.getByRole('button', { name: 'secrets.add' }))
    expect(screen.getByLabelText('secrets.value')).toHaveValue('')
    expect(screen.getByLabelText('secrets.key')).toHaveFocus()
    expect(screen.getByLabelText('secrets.value')).toHaveAttribute(
      'type',
      'password',
    )

    fireEvent.change(screen.getByLabelText('secrets.key'), {
      target: { value: '  DEPLOY_TOKEN  ' },
    })
    fireEvent.change(screen.getByLabelText('secrets.value'), {
      target: { value: 'private-value' },
    })
    fireEvent.submit(screen.getByRole('form', { name: 'secrets.add' }))
    expect(mocks.upsert).toHaveBeenCalledWith(
      { key: 'DEPLOY_TOKEN', value: 'private-value' },
      { onSuccess: expect.any(Function), onError: expect.any(Function) },
    )
    act(() => mocks.upsert.mock.calls[0]![1].onError(new Error('failure')))
    expect(screen.getByRole('alert')).toHaveTextContent('secrets.saveError')
    expect(screen.getByLabelText('secrets.value')).toHaveValue('private-value')
    act(() => mocks.upsert.mock.calls[0]![1].onSuccess())
    expect(
      screen.queryByRole('form', { name: 'secrets.add' }),
    ).not.toBeInTheDocument()
    expect(toast.success).toHaveBeenCalledWith('secrets.saved')
  })

  it('makes replacement explicit and preserves the key during rotation', () => {
    setup(1)
    fireEvent.click(
      screen.getByRole('button', { name: 'secrets.replaceFor SECRET_01' }),
    )
    expect(
      screen.getByRole('form', { name: 'secrets.replace' }),
    ).toHaveTextContent('secrets.replaceWarning')
    expect(
      screen.getByRole('form', { name: 'secrets.replace' }),
    ).toHaveTextContent('SECRET_01')
    expect(screen.queryByLabelText('secrets.key')).not.toBeInTheDocument()
    expect(screen.getByLabelText('secrets.value')).toHaveValue('')
    expect(screen.getByLabelText('secrets.value')).toHaveFocus()
    fireEvent.change(screen.getByLabelText('secrets.value'), {
      target: { value: 'rotated' },
    })
    fireEvent.submit(screen.getByRole('form', { name: 'secrets.replace' }))
    expect(mocks.upsert).toHaveBeenCalledWith(
      { key: 'SECRET_01', value: 'rotated' },
      expect.objectContaining({ onSuccess: expect.any(Function) }),
    )
    act(() => mocks.upsert.mock.calls[0]![1].onSuccess())
    expect(toast.success).toHaveBeenCalledWith('secrets.replaced')
  })

  it('labels a duplicate key as replacement and locks the draft while saving', () => {
    const view = setup(1)
    fireEvent.click(screen.getByRole('button', { name: 'secrets.add' }))
    fireEvent.change(screen.getByLabelText('secrets.key'), {
      target: { value: 'SECRET_01' },
    })
    expect(screen.getByText('secrets.replaceWarning')).toBeInTheDocument()
    fireEvent.change(screen.getByLabelText('secrets.value'), {
      target: { value: 'new-value' },
    })
    fireEvent.click(screen.getByRole('button', { name: 'secrets.replace' }))
    expect(mocks.upsert).toHaveBeenCalledTimes(1)

    mocks.upsertPending = true
    view.rerender(page())
    expect(screen.getByRole('form', { name: 'secrets.add' })).toHaveAttribute(
      'aria-busy',
      'true',
    )
    expect(screen.getByLabelText('secrets.key')).toBeDisabled()
    expect(screen.getByLabelText('secrets.value')).toBeDisabled()
    expect(
      screen.getByRole('button', { name: 'secrets.replace' }),
    ).toBeDisabled()
    expect(screen.getByRole('button', { name: 'common.cancel' })).toBeDisabled()
  })

  it('keeps deletion open through failure and pending, then closes after success', () => {
    const view = setup(1)
    fireEvent.click(
      screen.getByRole('button', { name: 'secrets.deleteFor SECRET_01' }),
    )
    expect(screen.getByRole('alertdialog')).toHaveTextContent(
      'secrets.deleteWarning',
    )
    fireEvent.click(screen.getByRole('button', { name: 'common.cancel' }))
    expect(mocks.remove).not.toHaveBeenCalled()

    fireEvent.click(
      screen.getByRole('button', { name: 'secrets.deleteFor SECRET_01' }),
    )
    fireEvent.click(screen.getByRole('button', { name: 'common.delete' }))
    expect(mocks.remove).toHaveBeenCalledTimes(1)
    expect(mocks.remove.mock.calls[0]![0]).toBe('secret-1')
    mocks.removePending = true
    view.rerender(page())
    expect(screen.getByRole('button', { name: 'common.delete' })).toBeDisabled()
    expect(screen.getByRole('button', { name: 'common.cancel' })).toBeDisabled()
    fireEvent.click(screen.getByRole('button', { name: 'common.delete' }))
    expect(mocks.remove).toHaveBeenCalledTimes(1)

    mocks.removePending = false
    view.rerender(page())
    act(() => mocks.remove.mock.calls[0]![1].onError(new Error('failure')))
    expect(screen.getByRole('alertdialog')).toBeInTheDocument()
    expect(screen.getByRole('alert')).toHaveTextContent('secrets.deleteError')
    fireEvent.click(screen.getByRole('button', { name: 'common.delete' }))
    expect(mocks.remove).toHaveBeenCalledTimes(2)
    act(() => mocks.remove.mock.calls[1]![1].onSuccess())
    expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument()
    expect(toast.success).toHaveBeenCalledWith('secrets.deleted')
  })
})
