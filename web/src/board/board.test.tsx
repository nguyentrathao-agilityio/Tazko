import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { App } from '@/App'
import { Toaster } from '@/ui/Toaster'

type Call = { url: string; method: string; body?: unknown }

function json(body: unknown, status = 200) {
  return new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json' } })
}

const me = {
  id: 1,
  email: 'mai@example.com',
  name: 'Mai Tran',
  is_super_admin: false,
  csrf_token: 'c'.repeat(64),
  companies: [{ slug: 'acme', name: 'Acme Studio', role: 'member' }],
}

let role = 'owner'
let calls: Call[] = []

function board() {
  return {
    id: 7,
    name: 'Sprint 15',
    description: '',
    background: 'sea',
    restricted: true,
    closed: false,
    starred: false,
    project: { id: 4, name: 'Website relaunch' },
    role,
    can: { edit: role !== 'observer', manage: role === 'owner', invite: role === 'owner', create_board: role !== 'observer' },
    people: [
      { id: 1, name: 'Mai Tran', email: 'mai@example.com', role, access: true },
      { id: 2, name: 'Jo Lee', email: 'jo@example.com', role: 'member', access: false },
    ],
    lists: [
      {
        id: 11,
        title: 'To do',
        position: 'V',
        cards: [
          { id: 21, title: 'Write copy', position: 'V' },
          { id: 22, title: 'Fix header', position: 'k', labels: [31] },
        ],
      },
      { id: 12, title: 'Doing', position: 'k', cards: [] },
    ],
    labels: [{ id: 31, name: 'Bug', color: 3 }],
    archived_lists: 0,
  }
}

beforeEach(() => {
  calls = []
  role = 'owner'
  vi.stubGlobal(
    'fetch',
    vi.fn(async (url: string, init: RequestInit = {}) => {
      const method = init.method ?? 'GET'
      calls.push({ url, method, body: init.body ? JSON.parse(String(init.body)) : undefined })
      if (url === '/api/v1/me') return json(me)
      if (url === '/api/v1/c/acme/boards/7/inbound' && method === 'GET') return json({ hooks: [], defaults: { title: '/title', description: '/description', labels: '/labels', due: '/due', external_id: '/id' }, presets: [{ id: 'tool', name: 'A tool' }] })
      if (url === '/api/v1/c/acme/boards/7/inbound') return json({ id: 3, url: 'https://tazko.example/api/v1/in/acme/' + 'a'.repeat(64) }, 201)
      if (url === '/api/v1/c/acme/undo') return json({ kind: 'move', card: 21, board: 7, title: 'Write copy' })
      if (method !== 'GET') return method === 'POST' ? json({ id: 9 }, 201) : new Response(null, { status: 204 })
      if (url === '/api/v1/c/acme/boards/7') return json(board())
      if (url === '/api/v1/c/acme/boards/7/activity')
        return json({
          entries: [
            { id: 9, type: 'card_moved', actor: { id: 2, name: 'Jo Lee', email: 'jo@example.com' }, payload: { from_list: 11, to_list: 12 }, created_at: 1_700_000_000, card: { id: 21, title: 'Write copy' } },
            { id: 8, type: 'list_created', actor: null, payload: { title: 'Doing' }, created_at: 1_699_000_000, card: null },
          ],
        })
      if (url === '/api/v1/c/acme/boards/7/archive') return json({ lists: [{ id: 13, title: 'Old' }], cards: [] })
      return json({ error: 'not found' }, 404)
    }),
  )
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  window.history.pushState(null, '', '/')
})

function open(path: string) {
  window.history.pushState(null, '', path)
  render(
    <Toaster>
      <App />
    </Toaster>,
  )
}

describe('board', () => {
  it('shows lists, the restricted chip and the people with access', async () => {
    open('/c/acme/b/7')
    expect(await screen.findByRole('button', { name: 'Sprint 15' })).toBeTruthy()
    expect(screen.getByRole('region', { name: 'To do' })).toBeTruthy()
    expect(screen.getByRole('button', { name: /Restricted/ })).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: /Restricted/ }))
    const dialog = screen.getByRole('dialog', { name: 'Board access' })
    expect(within(dialog).getByRole('button', { name: /Jo Lee/ }).getAttribute('aria-pressed')).toBe('false')
    fireEvent.click(within(dialog).getByRole('button', { name: /Jo Lee/ }))
    await waitFor(() => expect(calls.some((c) => c.method === 'PUT')).toBe(true))
    expect(calls.find((c) => c.method === 'PUT')).toMatchObject({ url: '/api/v1/c/acme/boards/7/access', body: { restricted: true, people: [1, 2] } })
  })

  it('renames a list, adds a list and moves a list from its menu', async () => {
    open('/c/acme/b/7')
    fireEvent.click(await screen.findByRole('button', { name: 'Doing' }))
    const input = screen.getByLabelText('List title') as HTMLInputElement
    fireEvent.change(input, { target: { value: 'In progress' } })
    fireEvent.submit(input.form!)
    await waitFor(() => expect(calls.some((c) => c.method === 'PATCH')).toBe(true))
    expect(calls.find((c) => c.method === 'PATCH')).toMatchObject({ url: '/api/v1/c/acme/boards/7/lists/12', body: { title: 'In progress' } })

    fireEvent.click(screen.getByRole('button', { name: 'Add another list' }))
    fireEvent.change(screen.getByPlaceholderText('Enter list title'), { target: { value: 'Review' } })
    fireEvent.click(screen.getByRole('button', { name: 'Add list' }))
    await waitFor(() => expect(calls.some((c) => c.url.endsWith('/lists') && c.method === 'POST')).toBe(true))

    fireEvent.click(within(screen.getByRole('region', { name: 'Doing' })).getByRole('button', { name: 'List actions' }))
    fireEvent.click(screen.getByRole('button', { name: 'Move list' }))
    fireEvent.change(screen.getByLabelText('Position'), { target: { value: '0' } })
    fireEvent.click(screen.getByRole('button', { name: 'Move' }))
    await waitFor(() => expect(calls.some((c) => c.url.endsWith('/move'))).toBe(true))
    expect(calls.find((c) => c.url.endsWith('/move'))?.body).toEqual({ after: null })
  })

  it('gives observers a read-only board', async () => {
    role = 'observer'
    open('/c/acme/b/7')
    expect(await screen.findByText(/You are an observer on this project/)).toBeTruthy()
    expect(screen.queryByRole('button', { name: 'Add another list' })).toBeNull()
    expect(screen.queryByRole('button', { name: 'List actions' })).toBeNull()
    expect(screen.queryByRole('button', { name: 'Share' })).toBeNull()
  })

  it('restores archived lists from the board menu', async () => {
    open('/c/acme/b/7')
    fireEvent.click(await screen.findByRole('button', { name: 'Board menu' }))
    fireEvent.click(screen.getByRole('button', { name: 'Archived items' }))
    fireEvent.click(await screen.findByRole('button', { name: 'Restore' }))
    await waitFor(() => expect(calls.some((c) => c.url === '/api/v1/c/acme/boards/7/lists/13/restore')).toBe(true))
  })
  it('makes one card per pasted line', async () => {
    open('/c/acme/b/7')
    const doing = await screen.findByRole('region', { name: 'Doing' })
    fireEvent.click(within(doing).getByRole('button', { name: 'Add a card' }))
    fireEvent.change(within(doing).getByLabelText('Card title'), { target: { value: 'Buy milk\n\nCall Jo\nBook room' } })
    expect(within(doing).getByText('3 lines: one card per line.')).toBeTruthy()
    fireEvent.click(within(doing).getByRole('button', { name: 'Add 3 cards' }))
    await waitFor(() => expect(calls.some((c) => c.url === '/api/v1/c/acme/boards/7/cards')).toBe(true))
    expect(calls.find((c) => c.url === '/api/v1/c/acme/boards/7/cards')?.body).toEqual({ list_id: 12, titles: ['Buy milk', 'Call Jo', 'Book room'] })
  })

  it('selects cards with shift-click or S, acts on them together and undoes it', async () => {
    open('/c/acme/b/7')
    const first = await screen.findByRole('button', { name: 'Write copy' })
    fireEvent.click(first, { shiftKey: true })
    expect(window.location.pathname).toBe('/c/acme/b/7')
    const second = screen.getByRole('button', { name: 'Fix header' })
    fireEvent.mouseOver(second)
    second.focus()
    fireEvent.keyDown(window, { key: 's' })
    const bar = screen.getByRole('toolbar', { name: 'Selected cards' })
    expect(within(bar).getByText('2 selected')).toBeTruthy()

    fireEvent.change(within(bar).getByLabelText('Add a label to the selected cards'), { target: { value: '31' } })
    await screen.findByText('Labelled 2 cards')
    expect(calls.filter((c) => c.method === 'PUT').map((c) => c.url)).toEqual(['/api/v1/c/acme/boards/7/cards/21/labels/31'])
    fireEvent.click(screen.getByRole('button', { name: 'Undo' }))
    await waitFor(() => expect(calls.find((c) => c.method === 'PUT' && (c.body as { on: boolean }).on === false)?.url).toBe('/api/v1/c/acme/boards/7/cards/21/labels/31'))

    fireEvent.click(first, { metaKey: true })
    fireEvent.change(within(screen.getByRole('toolbar', { name: 'Selected cards' })).getByLabelText('Move selected cards to a list'), { target: { value: '12' } })
    await screen.findByText('Moved 1 cards')
    expect(calls.find((c) => c.url.endsWith('/cards/21/move'))?.body).toEqual({ list_id: 12, after: null })
    fireEvent.click(screen.getByRole('button', { name: 'Undo' }))
    await waitFor(() => expect(calls.filter((c) => c.url.endsWith('/cards/21/move')).at(-1)?.body).toEqual({ list_id: 11, after: null }))
  })

  it('undoes the last change with Ctrl+Z but not while typing', async () => {
    open('/c/acme/b/7')
    await screen.findByRole('region', { name: 'Doing' })
    fireEvent.keyDown(window, { key: 'z', code: 'KeyZ', ctrlKey: true })
    expect(await screen.findByText('Undid the last change to Write copy')).toBeTruthy()
    expect(calls.find((c) => c.url === '/api/v1/c/acme/undo')?.body).toEqual({ board: 7 })
    const doing = screen.getByRole('region', { name: 'Doing' })
    fireEvent.click(within(doing).getByRole('button', { name: 'Add a card' }))
    fireEvent.keyDown(within(doing).getByLabelText('Card title'), { key: 'z', code: 'KeyZ', metaKey: true })
    expect(calls.filter((c) => c.url === '/api/v1/c/acme/undo')).toHaveLength(1)
  })

  it('adds an incoming webhook and shows its secret address once', async () => {
    open('/c/acme/b/7')
    fireEvent.click(await screen.findByRole('button', { name: 'Board menu' }))
    fireEvent.click(screen.getByRole('button', { name: 'Incoming webhooks' }))
    expect(await screen.findByText('No incoming webhooks yet.')).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: 'Add an incoming webhook' }))
    fireEvent.change(screen.getByLabelText('Name'), { target: { value: 'Alerts' } })
    fireEvent.click(screen.getByRole('button', { name: 'Create' }))
    await waitFor(() => expect(calls.find((c) => c.url === '/api/v1/c/acme/boards/7/inbound' && c.method === 'POST')?.body).toEqual({ name: 'Alerts', list_id: 11, mapping: { title: '/title', description: '/description', labels: '/labels', due: '/due', external_id: '/id' } }))
    expect((await screen.findByLabelText('Webhook address')).textContent).toContain('/api/v1/in/acme/')
  })

  it('adds a preset incoming webhook without a field mapping', async () => {
    open('/c/acme/b/7')
    fireEvent.click(await screen.findByRole('button', { name: 'Board menu' }))
    fireEvent.click(screen.getByRole('button', { name: 'Incoming webhooks' }))
    fireEvent.click(await screen.findByRole('button', { name: 'Add an incoming webhook' }))
    fireEvent.change(screen.getByLabelText('Name'), { target: { value: 'Tool' } })
    fireEvent.change(screen.getByLabelText('Sent by'), { target: { value: 'tool' } })
    expect(screen.getByText('Field mapping').closest('details')?.hidden).toBe(true)
    fireEvent.click(screen.getByRole('button', { name: 'Create' }))
    await waitFor(() => expect(calls.find((c) => c.url === '/api/v1/c/acme/boards/7/inbound' && c.method === 'POST')?.body).toEqual({ name: 'Tool', list_id: 11, mapping: { preset: 'tool' } }))
  })

  it('has a select mode for touch screens and clears it with Escape', async () => {
    open('/c/acme/b/7')
    fireEvent.click(await screen.findByRole('button', { name: 'Select' }))
    expect(screen.getByText('Tap cards to select them.')).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: 'Fix header' }))
    expect(within(screen.getByRole('toolbar', { name: 'Selected cards' })).getByText('1 selected')).toBeTruthy()
    fireEvent.keyDown(window, { key: 'Escape' })
    expect(screen.queryByRole('toolbar', { name: 'Selected cards' })).toBeNull()
  })

  it('sets labels, people and a due date typed into the new card title', async () => {
    open('/c/acme/b/7')
    const doing = await screen.findByRole('region', { name: 'Doing' })
    fireEvent.click(within(doing).getByRole('button', { name: 'Add a card' }))
    const box = within(doing).getByLabelText('Card title')
    fireEvent.change(box, { target: { value: 'Fix login #b' } })
    fireEvent.keyDown(box, { key: 'Tab' })
    expect((box as HTMLTextAreaElement).value).toBe('Fix login #bug ')
    fireEvent.change(box, { target: { value: 'Fix login #bug @mai ^2030-01-02 @jo' } })
    const preview = within(doing).getByLabelText('Will be set on the new card')
    expect(within(preview).getByText('Bug')).toBeTruthy()
    expect(within(preview).getByText('@Mai Tran')).toBeTruthy()
    expect(within(doing).getByText('No one on this board matches “@jo”.')).toBeTruthy()
    fireEvent.keyDown(box, { key: 'Enter' })
    await waitFor(() => expect(calls.some((c) => c.url === '/api/v1/c/acme/boards/7/cards')).toBe(true))
    expect(calls.find((c) => c.url === '/api/v1/c/acme/boards/7/cards')?.body).toEqual({
      list_id: 12,
      items: [{ title: 'Fix login @jo', labels: [31], members: [1], due_at: Math.floor(new Date(2030, 0, 2, 12).getTime() / 1000) }],
    })
  })

  it('renames a card from quick edit and sorts a list from its menu', async () => {
    open('/c/acme/b/7')
    const card = await screen.findByRole('button', { name: 'Write copy' })
    fireEvent.click(within(card).getByRole('button', { name: 'Quick edit' }))
    const box = screen.getByRole('dialog', { name: 'Quick edit' })
    fireEvent.change(within(box).getByLabelText('Card title'), { target: { value: 'Write the copy' } })
    fireEvent.click(within(box).getByRole('button', { name: 'Save' }))
    await waitFor(() => expect(calls.some((c) => c.method === 'PATCH')).toBe(true))
    expect(calls.find((c) => c.method === 'PATCH')).toMatchObject({ url: '/api/v1/c/acme/boards/7/cards/21', body: { title: 'Write the copy' } })

    fireEvent.click(within(screen.getByRole('region', { name: 'To do' })).getByRole('button', { name: 'List actions' }))
    fireEvent.click(screen.getByRole('button', { name: 'Sort by…' }))
    fireEvent.click(screen.getByRole('button', { name: 'Card name (A to Z)' }))
    await waitFor(() => expect(calls.some((c) => c.url.endsWith('/sort'))).toBe(true))
    expect(calls.find((c) => c.url.endsWith('/sort'))?.body).toEqual({ by: 'name' })
  })
  it('shows board activity from the board menu', async () => {
    open('/c/acme/b/7')
    fireEvent.click(await screen.findByRole('button', { name: 'Board menu' }))
    fireEvent.click(screen.getByRole('button', { name: 'Activity' }))
    expect(await screen.findByText(/moved “Write copy” from To do to Doing/)).toBeTruthy()
    expect(screen.getByText(/added the list Doing/)).toBeTruthy()
  })
})
