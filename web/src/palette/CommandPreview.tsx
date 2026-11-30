import { t, type MessageKey } from '@/i18n'
import type { BoardPerson, CardData, Label, ListData } from '@/board/types'
import { shortDate } from '@/card/look'
import { displayName } from '@/ui/names'
import type { Structured } from '@/palette/structured'

const SHOWN = 5

export function CommandPreview({ cmd, cards, lists, labels, people, filtered }: { cmd: Structured; cards: CardData[]; lists: ListData[]; labels: Label[]; people: BoardPerson[]; filtered: boolean }) {
  if (cmd.problems.length) {
    return (
      <div className="cmdp bad" role="status">
        {cmd.problems.map((p) => {
          const at = p.indexOf(':')
          const [kind, text] = at < 0 ? [p, ''] : [p.slice(0, at), p.slice(at + 1)]
          return <p key={p}>{t(`command.problem.${kind}` as MessageKey, { text })}</p>
        })}
      </div>
    )
  }

  const a = cmd.actions
  const name = (id: number) => {
    const p = people.find((x) => x.id === id)
    return p ? displayName(p.name, p.email) : ''
  }
  const parts = [
    a.move !== null && t('command.move', { list: lists.find((l) => l.id === a.move)?.title ?? '' }),
    a.labels.length > 0 && t('command.label', { labels: a.labels.map((id) => labels.find((l) => l.id === id)?.name ?? '').join(', ') }),
    a.members.length > 0 && t('command.assign', { people: a.members.map(name).join(', ') }),
    a.due !== null && t('command.due', { when: shortDate(a.due) }),
    a.done && t('command.done'),
    a.archive && t('command.archive'),
  ].filter(Boolean)
  return (
    <div className="cmdp" role="status">
      <p>
        <b>{t('command.cards', { n: cards.length })}</b> {parts.join(' · ')}
      </p>
      {cards.length > 0 ? (
        <ul>
          {cards.slice(0, SHOWN).map((c) => (
            <li key={c.id}>{c.title}</li>
          ))}
          {cards.length > SHOWN && <li className="muted">{t('command.more', { n: cards.length - SHOWN })}</li>}
        </ul>
      ) : (
        <p className="muted">{t('command.none')}</p>
      )}
      {filtered && <p className="hint">{t('command.filtered')}</p>}
      {cards.length > 0 && <p className="hint">{t('command.enter')}</p>}
    </div>
  )
}
