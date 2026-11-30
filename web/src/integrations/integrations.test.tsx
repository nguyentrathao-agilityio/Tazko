import { describe, expect, it } from 'vitest'
import { changeLinks } from '@/integrations/ChangePreviews'

describe('change links', () => {
  it('finds pull and merge request addresses in a description', () => {
    const html =
      '<p>See <a href="https://github.com/acme/shop/pull/42">#42</a> and https://git.example.com/team/shop/-/merge_requests/7 and https://github.com/acme/shop/pull/42 again, not https://github.com/acme/shop/issues/3</p>'
    expect(changeLinks(html)).toEqual(['https://github.com/acme/shop/pull/42', 'https://git.example.com/team/shop/-/merge_requests/7'])
  })
})
