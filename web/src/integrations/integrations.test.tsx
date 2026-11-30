import { render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { ChangePreviews } from '@/integrations/ChangePreviews'

afterEach(() => vi.unstubAllGlobals())

describe('linked changes', () => {
  it('shows connected pull and merge requests and hides the rest', async () => {
    const changes = [
      { connected: true, repo: 'acme/shop', number: 42, title: 'Fix checkout', state: 'merged', author: 'mai', url: 'https://github.com/acme/shop/pull/42' },
      { connected: false, repo: 'acme/web', number: 3, url: 'https://github.com/acme/web/pull/3' },
      { connected: true, repo: 'a/b', number: 1, url: 'https://gitlab.com/a/b/-/merge_requests/1', error: 'the token was refused' },
    ]
    const linked = [{ kind: 'commit', url: 'https://github.com/acme/shop/commit/abc', title: 'Add tests for #9', state: '' }]
    vi.stubGlobal('fetch', vi.fn(async () => new Response(JSON.stringify({ changes, linked }), { headers: { 'content-type': 'application/json' } })))
    render(<ChangePreviews cardPath="/api/v1/c/acme/boards/7/cards/9" description="<p>x</p>" />)
    expect((await screen.findByRole('link', { name: 'acme/shop#42' })).getAttribute('href')).toBe('https://github.com/acme/shop/pull/42')
    expect(screen.getByText('merged')).toBeTruthy()
    expect(screen.queryByText('acme/web#3')).toBeNull()
    expect(screen.queryByText('a/b#1')).toBeNull()
    expect(screen.getByRole('link', { name: 'Add tests for #9' })).toBeTruthy()
  })
})
