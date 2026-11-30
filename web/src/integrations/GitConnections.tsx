import { useState, type FormEvent } from 'react'
import { api } from '@/http'
import { t } from '@/i18n'
import { useRun } from '@/projects/useRun'
import { ErrorNote } from '@/ui/ErrorNote'
import { when } from '@/ui/format'
import { useLoad } from '@/ui/useLoad'
import { SecretModal } from '@/tokens/SecretModal'

type Connection = { id: number; provider: string; host: string; account: string; created_at: number; by: string | null; events: boolean; last_event_at: number | null }
type Host = { provider: string; host: string }

const PROVIDER_NAME: Record<string, string> = { github: 'GitHub', gitlab: 'GitLab' }

const providerName = (p: string) => PROVIDER_NAME[p] ?? p

export function GitConnections({ path }: { path: string }) {
  const { data, error: loadError, reload } = useLoad(() => api<{ connections: Connection[]; hosts: Host[] }>('GET', path), path)
  const { error, run } = useRun(reload)
  const [asking, setAsking] = useState<number | null>(null)
  const [events, setEvents] = useState<{ host: string; text: string } | null>(null)
  const [replacing, setReplacing] = useState<number | null>(null)
  const setUp = (c: Connection) =>
    void run(async () => {
      const made = await api<{ url: string; secret: string }>('POST', `${path}/${c.id}/events`)
      setReplacing(null)
      setEvents({ host: c.host, text: `${made.url}\n${made.secret}` })
    })
  const free = (data?.hosts ?? []).filter((h) => !data?.connections.some((c) => c.host === h.host))

  const add = (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault()
    const form = e.currentTarget
    const f = new FormData(form)
    void run(async () => {
      await api('POST', path, { host: String(f.get('host') ?? ''), token: String(f.get('token') ?? '').trim() })
      form.reset()
    })
  }

  return (
    <section className="box">
      <h2 style={{ marginTop: 0 }}>{t('git.title')}</h2>
      <p className="muted">{t('git.lead')}</p>
      <ErrorNote message={error ?? loadError} />
      {data?.connections.length === 0 && <p className="hint">{t('git.none')}</p>}
      {data?.connections.map((c) => (
        <div className="hook" key={c.id}>
          <div className="row hookr">
            <div className="grow hooku">
              <b>
                {providerName(c.provider)} · {c.host}
              </b>
              <small className="muted">
                {t('git.as', { account: c.account, by: c.by ?? '—', when: when(c.created_at) })}
                {c.last_event_at && ` · ${t('git.lastEvent', { when: when(c.last_event_at) })}`}
              </small>
            </div>
            {replacing === c.id ? (
              <>
                <button type="button" className="btn sm danger" onClick={() => setUp(c)}>
                  {t('git.confirmReplace')}
                </button>
                <button type="button" className="btn sm" onClick={() => setReplacing(null)}>
                  {t('common.cancel')}
                </button>
              </>
            ) : asking === c.id ? (
              <>
                <button type="button" className="btn sm danger" onClick={() => void run(() => api('DELETE', `${path}/${c.id}`)).then(() => setAsking(null))}>
                  {t('git.confirmRemove')}
                </button>
                <button type="button" className="btn sm" onClick={() => setAsking(null)}>
                  {t('common.cancel')}
                </button>
              </>
            ) : (
              <>
                <button type="button" className="btn sm" onClick={() => (c.events ? setReplacing(c.id) : setUp(c))}>
                  {c.events ? t('git.replaceEvents') : t('git.events')}
                </button>
                <button type="button" className="btn sm" onClick={() => setAsking(c.id)}>
                  {t('git.remove')}
                </button>
              </>
            )}
          </div>
        </div>
      ))}
      {free.length > 0 && (
        <form onSubmit={add} style={{ marginTop: 12 }}>
          <div className="field">
            <label htmlFor="git-host">{t('git.server')}</label>
            <select id="git-host" name="host" style={{ width: '100%' }}>
              {free.map((h) => (
                <option key={h.host} value={h.host}>
                  {providerName(h.provider)} · {h.host}
                </option>
              ))}
            </select>
          </div>
          <div className="field">
            <label htmlFor="git-token">{t('git.token')}</label>
            <input type="password" id="git-token" name="token" autoComplete="off" required maxLength={500} />
            <small className="hint">{t('git.tokenHint')}</small>
          </div>
          <button type="submit" className="btn primary sm">
            {t('git.connect')}
          </button>
        </form>
      )}
      <p className="hint">{t('git.selfHosted')}</p>
      {events && <SecretModal title={t('git.eventsTitle', { host: events.host })} lead={t('git.eventsLead')} label={t('git.eventsLabel')} text={events.text} onClose={() => setEvents(null)} />}
    </section>
  )
}
