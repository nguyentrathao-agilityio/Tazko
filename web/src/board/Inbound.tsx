import { useState, type FormEvent } from 'react'
import { api } from '@/http'
import { t } from '@/i18n'
import { ago } from '@/card/look'
import { useLoad } from '@/ui/useLoad'
import type { BoardData } from '@/board/types'

type Mapping = { title: string; description: string; labels: string; due: string; external_id: string }
type Hook = { id: number; name: string; list_id: number; mapping: Mapping; created_at: number; last_received: number | null; failures: number }
type Delivery = { id: number; received_at: number; status: number; card_id: number | null; external_id: string | null; note: string }

const FIELDS: (keyof Mapping)[] = ['title', 'description', 'labels', 'due', 'external_id']

export function Inbound({ board, base, run }: { board: BoardData; base: string; run: (fn: () => Promise<unknown>) => Promise<boolean> }) {
  const path = `${base}/inbound`
  const { data, reload } = useLoad(() => api<{ hooks: Hook[]; defaults: Mapping }>('GET', path), path)
  const [shown, setShown] = useState<{ name: string; url: string } | null>(null)
  const [open, setOpen] = useState<number | null>(null)
  const [adding, setAdding] = useState(false)
  const [asking, setAsking] = useState<{ id: number; kind: 'rotate' | 'revoke' } | null>(null)
  const [copied, setCopied] = useState<'ok' | 'failed' | null>(null)
  const listName = (id: number) => board.lists.find((l) => l.id === id)?.title ?? '—'

  const add = (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault()
    const form = new FormData(e.currentTarget)
    const mapping = Object.fromEntries(FIELDS.map((f) => [f, String(form.get(`map-${f}`) ?? '').trim()]))
    const name = String(form.get('name') ?? '').trim()
    void run(async () => {
      const made = await api<{ url: string }>('POST', path, { name, list_id: Number(form.get('list')), mapping })
      setShown({ name, url: made.url })
      setCopied(null)
      setAdding(false)
      reload()
    })
  }

  const rotate = (h: Hook) =>
    void run(async () => {
      const made = await api<{ url: string }>('POST', `${path}/${h.id}/secret`)
      setShown({ name: h.name, url: made.url })
      setCopied(null)
    })

  const revoke = (h: Hook) => void run(() => api('DELETE', `${path}/${h.id}`)).then(reload)

  const copy = (url: string) =>
    void (navigator.clipboard?.writeText(url) ?? Promise.reject(new Error('no clipboard'))).then(
      () => setCopied('ok'),
      () => setCopied('failed'),
    )

  return (
    <>
      <p className="hint" style={{ marginTop: 0 }}>
        {t('inbound.lead')}
      </p>
      {shown && (
        <div className="box" role="status" style={{ marginBottom: 12 }}>
          <b>{t('inbound.addressFor', { name: shown.name })}</b>
          <input type="text" readOnly value={shown.url} aria-label={t('inbound.address')} onFocus={(e) => e.currentTarget.select()} style={{ width: '100%', margin: '6px 0' }} />
          <p className="hint">{t('inbound.addressOnce')}</p>
          <button type="button" className="btn sm" onClick={() => copy(shown.url)}>
            {copied === 'ok' ? t('inbound.copied') : t('inbound.copy')}
          </button>
          {copied === 'failed' && <p className="hint">{t('inbound.copyFailed')}</p>}
        </div>
      )}
      {data?.hooks.length === 0 && !adding && <p className="hint">{t('inbound.none')}</p>}
      {data?.hooks.map((h) => (
        <div key={h.id} style={{ padding: '8px 0', borderBottom: '1px solid var(--line)' }}>
          <div className="row" style={{ flexWrap: 'nowrap' }}>
            <span style={{ flex: 1, minWidth: 0 }}>
              <b>{h.name}</b>
              <br />
              <small className="muted">
                {t('inbound.into', { list: listName(h.list_id) })} · {h.last_received ? t('inbound.last', { when: ago(h.last_received) }) : t('inbound.never')}
                {h.failures > 0 && ` · ${t('inbound.failures', { n: h.failures })}`}
              </small>
            </span>
            <button type="button" className="btn sm" aria-expanded={open === h.id} onClick={() => setOpen(open === h.id ? null : h.id)}>
              {t('inbound.deliveries')}
            </button>
          </div>
          {open === h.id && <Deliveries path={`${path}/${h.id}/deliveries`} />}
          {asking?.id === h.id ? (
            <div className="row" role="alert" style={{ marginTop: 6 }}>
              <span style={{ flex: 1 }}>{t(asking.kind === 'rotate' ? 'inbound.sureRotate' : 'inbound.sureRevoke')}</span>
              <button
                type="button"
                className={`btn sm${asking.kind === 'revoke' ? ' danger' : ''}`}
                onClick={() => {
                  setAsking(null)
                  if (asking.kind === 'rotate') rotate(h)
                  else revoke(h)
                }}
              >
                {t('inbound.yes')}
              </button>
              <button type="button" className="btn sm" onClick={() => setAsking(null)}>
                {t('inbound.cancel')}
              </button>
            </div>
          ) : (
            <div className="row" style={{ marginTop: 6 }}>
              <button type="button" className="btn sm" onClick={() => setAsking({ id: h.id, kind: 'rotate' })}>
                {t('inbound.rotate')}
              </button>
              <button type="button" className="btn sm danger" onClick={() => setAsking({ id: h.id, kind: 'revoke' })}>
                {t('inbound.revoke')}
              </button>
            </div>
          )}
        </div>
      ))}
      {adding ? (
        <form onSubmit={add} style={{ marginTop: 12 }}>
          <div className="field">
            <label htmlFor="ib-n">{t('inbound.name')}</label>
            <input type="text" id="ib-n" name="name" maxLength={80} required />
          </div>
          <div className="field">
            <label htmlFor="ib-l">{t('inbound.list')}</label>
            <select id="ib-l" name="list">
              {board.lists.map((l) => (
                <option key={l.id} value={l.id}>
                  {l.title}
                </option>
              ))}
            </select>
          </div>
          <details>
            <summary>{t('inbound.mapping')}</summary>
            <p className="hint">{t('inbound.mappingHint')}</p>
            {FIELDS.map((f) => (
              <div className="field" key={f}>
                <label htmlFor={`ib-${f}`}>{t(`inbound.field.${f}`)}</label>
                <input type="text" id={`ib-${f}`} name={`map-${f}`} defaultValue={data?.defaults[f] ?? ''} />
              </div>
            ))}
          </details>
          <div className="row" style={{ marginTop: 8 }}>
            <button type="submit" className="btn primary sm">
              {t('inbound.create')}
            </button>
            <button type="button" className="btn sm" onClick={() => setAdding(false)}>
              {t('common.cancel')}
            </button>
          </div>
        </form>
      ) : (
        <button type="button" className="btn sm" style={{ marginTop: 12 }} onClick={() => setAdding(true)}>
          {t('inbound.add')}
        </button>
      )}
    </>
  )
}

function Deliveries({ path }: { path: string }) {
  const { data } = useLoad(() => api<{ deliveries: Delivery[] }>('GET', path), path)
  if (!data) return null
  if (!data.deliveries.length) return <p className="hint">{t('inbound.noDeliveries')}</p>
  return (
    <ul style={{ margin: '6px 0', paddingLeft: 16 }}>
      {data.deliveries.map((d) => (
        <li key={d.id}>
          <small>
            <b>{d.status}</b> {ago(d.received_at)}
            {d.external_id && ` · ${d.external_id}`}
            {d.note && ` · ${d.note}`}
          </small>
        </li>
      ))}
    </ul>
  )
}
