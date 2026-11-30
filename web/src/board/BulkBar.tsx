import type { MessageKey } from '@/i18n'
import { t } from '@/i18n'
import { archiveCards, moveCards, setOnCards, type Outcome } from '@/board/bulk'
import type { BoardPerson, CardData, Label, ListData } from '@/board/types'
import { isObserver } from '@/roles'
import { displayName } from '@/ui/names'
import { useToast } from '@/ui/toast'

export function BulkBar({
  base,
  lists,
  labels,
  people,
  picked,
  run,
  onClear,
  onChanged,
}: {
  base: string
  lists: ListData[]
  labels: Label[]
  people: BoardPerson[]
  picked: number[]
  run: (fn: () => Promise<unknown>) => Promise<boolean>
  onClear: () => void
  onChanged: () => void
}) {
  const toast = useToast()
  const chosen = new Set(picked)
  const cards = lists.flatMap((l) => l.cards).filter((c) => chosen.has(c.id))

  const act = async (done: MessageKey, work: (cards: CardData[]) => Promise<Outcome>) => {
    const outcome = await work(cards)
    onClear()
    onChanged()
    if (outcome.error) await run(() => Promise.reject(outcome.error))
    if (outcome.done) toast(t(done, { n: outcome.done }), () => void run(outcome.undo))
  }

  const pick = (value: string, then: (id: number) => void) => {
    if (value) then(Number(value))
  }

  if (!cards.length)
    return (
      <div className="bulkbar" role="toolbar" aria-label={t('bulk.toolbar')}>
        <span className="muted">{t('bulk.pickHint')}</span>
        <button type="button" className="btn sm quiet" onClick={onClear}>
          {t('common.cancel')}
        </button>
      </div>
    )

  return (
    <div className="bulkbar" role="toolbar" aria-label={t('bulk.toolbar')}>
      <b>{t('table.selected', { n: cards.length })}</b>
      <select aria-label={t('table.moveSelected')} value="" onChange={(e) => pick(e.target.value, (list) => void act('table.moved', (c) => moveCards(base, lists, c, list)))}>
        <option value="">{t('table.moveTo')}</option>
        {lists.map((l) => (
          <option key={l.id} value={l.id}>
            {l.title}
          </option>
        ))}
      </select>
      {labels.length > 0 && (
        <select aria-label={t('bulk.label')} value="" onChange={(e) => pick(e.target.value, (id) => void act('bulk.labelled', (c) => setOnCards(base, c, 'labels', id)))}>
          <option value="">{t('bulk.addLabel')}</option>
          {labels.map((l) => (
            <option key={l.id} value={l.id}>
              {l.name || t('bulk.unnamedLabel')}
            </option>
          ))}
        </select>
      )}
      <select aria-label={t('bulk.assign')} value="" onChange={(e) => pick(e.target.value, (id) => void act('bulk.assigned', (c) => setOnCards(base, c, 'members', id)))}>
        <option value="">{t('bulk.assignTo')}</option>
        {people
          .filter((p) => p.access && !isObserver(p.role))
          .map((p) => (
            <option key={p.id} value={p.id}>
              {displayName(p.name, p.email)}
            </option>
          ))}
      </select>
      <button type="button" className="btn sm" onClick={() => void act('table.archived', (c) => archiveCards(base, c))}>
        {t('card.archive')}
      </button>
      <button type="button" className="btn sm quiet" onClick={onClear}>
        {t('table.clearSelection')}
      </button>
    </div>
  )
}
