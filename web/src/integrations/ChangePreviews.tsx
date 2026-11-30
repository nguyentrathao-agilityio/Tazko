import { api } from '@/http'
import { t } from '@/i18n'
import { useLoad } from '@/ui/useLoad'

type Change = { connected: boolean; error?: string; repo?: string; number?: number; title?: string; state?: 'open' | 'merged' | 'closed'; draft?: boolean; author?: string | null; url?: string }

const PILL = { open: '', merged: 'ok', closed: 'bad' } as const

export function ChangePreviews({ cardPath, description }: { cardPath: string; description: string }) {
  const path = `${cardPath}/changes`
  const { data } = useLoad(() => api<{ changes: Change[] }>('GET', path), `${path} ${description}`)
  const shown = (data?.changes ?? []).filter((c) => c.connected && !c.error && c.title && c.url)
  if (!shown.length) return null
  return (
    <ul className="changes" aria-label={t('git.changes')}>
      {shown.map((c) => (
        <li key={c.url}>
          <a href={c.url} target="_blank" rel="noopener noreferrer">
            {c.repo}#{c.number}
          </a>{' '}
          {c.title} <span className={`pill ${PILL[c.state ?? 'open']}`}>{t(`git.state.${c.state ?? 'open'}`)}</span>
          {c.draft && <small className="muted"> · {t('git.draft')}</small>}
          {c.author && <small className="muted"> · {c.author}</small>}
        </li>
      ))}
    </ul>
  )
}
