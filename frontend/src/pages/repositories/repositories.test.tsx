import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { Link, MemoryRouter } from 'react-router'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { ApiError, api } from '@/api/client'
import { RepositoriesPage } from './index'
vi.mock('@/api/client', async (original) => ({
  ...(await original<object>()),
  apiRetry: () => false, api: vi.fn(),
}))
afterEach(() => {
  cleanup()
  vi.resetAllMocks()
  vi.unstubAllGlobals()
})
describe('repository catalog identity', () => {
  it('keeps identical short slugs, external Git and missing storage separate', async () => {
    vi.mocked(api).mockResolvedValue({
      items: [
        {
          id: 'hosted',
          public_name: 'one/api',
          kind: 'hosted',
          ready: true,
          availability: 'missing',
          namespace: null,
        },
        {
          id: 'external',
          public_name: 'two/api',
          kind: 'external',
          ready: true,
          namespace: { registry_instance_id: 'registry', namespace_id: 'namespace' },
          state: 'active',
        },
      ],
    })
    render(
      <QueryClientProvider client={new QueryClient()}>
        <MemoryRouter>
          <RepositoriesPage />
        </MemoryRouter>
      </QueryClientProvider>,
    )
    expect((await screen.findByText('one/api')).closest('a')).toHaveAttribute(
      'href',
      '/catalog/repositories/hosted',
    )
    expect(screen.getByText('two/api').closest('a')?.getAttribute('href')).toContain(
      '/catalog/repositories/external',
    )
    expect(screen.getByText(/Хранилище недоступно/)).toBeInTheDocument()
    expect(screen.getByText(/Внешний Git/)).toBeInTheDocument()
    expect(vi.mocked(api).mock.calls).toHaveLength(1)
  })
})

const repository = (name: string) => ({ id: name, public_name: name, kind: 'hosted' })

function renderCatalog() {
  const client = new QueryClient({ defaultOptions: { queries: { gcTime: Infinity } } })
  render(
    <QueryClientProvider client={client}>
      <MemoryRouter>
        <Link to="?view_spaces=none">Сменить область</Link>
        <RepositoriesPage />
      </MemoryRouter>
    </QueryClientProvider>,
  )
  return client
}

function deferred<T>() {
  let resolve!: (value: T) => void
  let reject!: (error: Error) => void
  const promise = new Promise<T>((success, failure) => {
    resolve = success
    reject = failure
  })
  return { promise, resolve, reject }
}

function requestParams() {
  return vi.mocked(api).mock.calls.map(([url]) => {
    const params = new URLSearchParams(url.split('?')[1])
    return [params.get('search'), params.get('offset')]
  })
}

it('debounces typing, retains the current page and applies search at offset zero', async () => {
  const response = deferred<{ items: ReturnType<typeof repository>[]; total: number }>()
  vi.mocked(api)
    .mockResolvedValueOnce({ items: [repository('page-one')], total: 41 })
    .mockResolvedValueOnce({ items: [repository('page-two')], total: 41 })
    .mockReturnValueOnce(response.promise)
    .mockResolvedValueOnce({ items: [repository('committed')], total: 1 })
    .mockResolvedValue({ items: [repository('cleared')], total: 41 })
  renderCatalog()
  await screen.findByText('page-one')
  fireEvent.click(screen.getByRole('button', { name: 'Далее' }))
  await screen.findByText('page-two')

  const input = screen.getByRole('searchbox', { name: 'Поиск репозиториев' })
  input.focus()
  for (const value of ['P', 'PD', 'PDL', 'PDLC']) {
    fireEvent.change(input, { target: { value } })
  }
  expect(requestParams()).toEqual([['', '0'], ['', '20']])
  await waitFor(() => expect(requestParams()).toEqual([['', '0'], ['', '20'], ['PDLC', '0']]))
  expect(screen.getByText('page-two')).toBeInTheDocument()
  expect(input).toHaveFocus()

  fireEvent.change(input, { target: { value: 'PR' } })
  fireEvent.keyDown(input, { key: 'Enter' })
  await screen.findByText('committed')
  expect(vi.mocked(api).mock.calls[2][1]?.signal?.aborted).toBe(true)
  await act(async () => response.resolve({ items: [repository('stale')], total: 1 }))
  expect(screen.queryByText('stale')).not.toBeInTheDocument()

  fireEvent.click(screen.getByRole('button', { name: 'Очистить поиск' }))
  await screen.findByText('cleared')
  expect(requestParams()).toEqual([['', '0'], ['', '20'], ['PDLC', '0'], ['PR', '0'], ['', '0']])
  expect(input).toHaveFocus()
})

it.each([false, true])('retains rows only while access still applies (mobile %s)', async (mobile) => {
  vi.stubGlobal('matchMedia', () => ({ matches: mobile, addEventListener: vi.fn(), removeEventListener: vi.fn() }))
  const denied = deferred<never>()
  const next = deferred<{ items: ReturnType<typeof repository>[]; total: number }>()
  const request = vi.mocked(api)
    .mockResolvedValueOnce({ items: [repository('visible')], total: 1 })
    .mockRejectedValueOnce(new ApiError({ kind: 'api', status: 503, message: 'Unavailable' }))
    .mockResolvedValueOnce({ items: [repository('visible')], total: 1 })
    .mockReturnValueOnce(denied.promise)
    .mockReturnValueOnce(next.promise)
  const client = renderCatalog()
  await screen.findByText('visible')
  await act(async () => client.invalidateQueries({ queryKey: ['repository-catalog'] }))
  expect(await screen.findByText('Не удалось обновить список репозиториев.')).toBeInTheDocument()
  expect(screen.getByText('visible')).toBeInTheDocument()
  fireEvent.click(screen.getByRole('button', { name: 'Повторить' }))
  await waitFor(() => expect(screen.queryByRole('alert')).not.toBeInTheDocument())

  const input = screen.getByRole('searchbox', { name: 'Поиск репозиториев' })
  fireEvent.change(input, { target: { value: 'restricted' } })
  fireEvent.keyDown(input, { key: 'Enter' })
  await waitFor(() => expect(request).toHaveBeenCalledTimes(4))
  expect(screen.getByText('visible')).toBeInTheDocument()
  await act(async () => denied.reject(new ApiError({ kind: 'api', status: 403, message: 'Forbidden' })))
  await screen.findByText('Каталог недоступен.')
  expect(screen.queryByText('visible')).not.toBeInTheDocument()

  fireEvent.change(input, { target: { value: '' } })
  await waitFor(() => expect(request).toHaveBeenCalledTimes(5))
  expect(screen.queryByText('visible')).not.toBeInTheDocument()
  await act(async () => next.resolve({ items: [repository('now-accessible')], total: 1 }))
  await screen.findByText('now-accessible')

  request.mockResolvedValueOnce({ items: [], total: 0 })
  fireEvent.click(screen.getByRole('link', { name: 'Сменить область' }))
  expect(screen.queryByText('now-accessible')).not.toBeInTheDocument()
  await screen.findByText('Репозиториев пока нет.')
  expect(request.mock.lastCall?.[0]).toContain('view_spaces=none')
})
