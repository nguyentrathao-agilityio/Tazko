import { api } from '@/http'
import { t } from '@/i18n'
import { gitPreviewApi } from '@/paths'
import { useLoad } from '@/ui/useLoad'

type Preview = { connected: boolean; error?: string; repo?: string; number?: number; title?: string; state?: string; draft?: boolean; author?: string | null; url?: string }

const CHANGE_LINK = /https:\/\/[^\s"'<>]+?\/(?:pull|-\/merge_requests)\/\d+/g

export function changeLinks(html: string): string[] {
  return [...new Set(html.match(CHANGE_LINK) ?? [])].slice(0, 5)
}

function Change({ slug, url }: { slug: string; url: string }) {
  const path = gitPreviewApi(slug, url)
  const { data } = useLoad(() => api<Preview>('GET', path), path)
  if (!data || !data.connected || data.error || !data.title) return null
  return (
    <li>
      <a href={data.url ?? url} target="_blank" rel="noopener noreferrer">
        {data.repo}#{data.number}
      </a>{' '}
      {data.title} <span className={`pill ${data.state === 'merged' ? 'ok' : data.state === 'closed' ? 'bad' : ''}`}>{t(`git.state.${data.state === 'merged' || data.state === 'closed' ? data.state : 'open'}`)}</span>
      {data.draft && <small className="muted"> · {t('git.draft')}</small>}
      {data.author && <small className="muted"> · {data.author}</small>}
    </li>
  )
}

export function ChangePreviews({ slug, html }: { slug: string; html: string }) {
  const links = changeLinks(html)
  if (!links.length) return null
  return (
    <ul className="changes" aria-label={t('git.changes')}>
      {links.map((u) => (
        <Change key={u} slug={slug} url={u} />
      ))}
    </ul>
  )
}
