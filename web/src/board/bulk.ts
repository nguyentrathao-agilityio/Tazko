import { api } from '@/http'
import type { CardData, ListData } from '@/board/types'
import { doneBody } from '@/card/repeat'

export type Undo = () => Promise<unknown>

export type Outcome = { done: number; undo: Undo; error: unknown }

export const eachAtOnce = (cards: CardData[], call: (c: CardData) => Promise<unknown>) => Promise.all(cards.map(call))

async function settle(cards: CardData[], call: (c: CardData) => Promise<unknown>): Promise<{ ok: CardData[]; error: unknown }> {
  const results = await Promise.allSettled(cards.map(call))
  const failed = results.find((r): r is PromiseRejectedResult => r.status === 'rejected')
  return { ok: cards.filter((_, i) => results[i].status === 'fulfilled'), error: failed ? failed.reason : null }
}

export function thrown(o: Outcome): Outcome {
  if (o.error) throw o.error
  return o
}

function placeOf(lists: ListData[], card: number): { list: number; after: number | null } | null {
  for (const l of lists) {
    const i = l.cards.findIndex((c) => c.id === card)
    if (i >= 0) return { list: l.id, after: i > 0 ? l.cards[i - 1].id : null }
  }
  return null
}

export async function moveCards(base: string, lists: ListData[], cards: CardData[], list: number): Promise<Outcome> {
  const moving = new Set(cards.map((c) => c.id))
  const rest = (lists.find((l) => l.id === list)?.cards ?? []).filter((c) => !moving.has(c.id))
  let after: number | null = rest.length ? rest[rest.length - 1].id : null
  const moved: { card: CardData; place: ReturnType<typeof placeOf> }[] = []
  let error: unknown = null
  for (const c of cards) {
    const place = placeOf(lists, c.id)
    try {
      await api('POST', `${base}/cards/${c.id}/move`, { list_id: list, after })
    } catch (e) {
      error = e
      break
    }
    moved.push({ card: c, place })
    after = c.id
  }
  const undo = async () => {
    for (const { card, place } of moved) {
      if (place) await api('POST', `${base}/cards/${card.id}/move`, { list_id: place.list, after: place.after })
    }
  }
  return { done: moved.length, undo, error }
}

export async function setOnCards(base: string, cards: CardData[], kind: 'labels' | 'members', id: number): Promise<Outcome> {
  const { ok, error } = await settle(
    cards.filter((c) => !(c[kind] ?? []).includes(id)),
    (c) => api('PUT', `${base}/cards/${c.id}/${kind}/${id}`, { on: true }),
  )
  return { done: cards.length, undo: () => eachAtOnce(ok, (c) => api('PUT', `${base}/cards/${c.id}/${kind}/${id}`, { on: false })), error }
}

export async function archiveCards(base: string, cards: CardData[]): Promise<Outcome> {
  const { ok, error } = await settle(cards, (c) => api('POST', `${base}/cards/${c.id}/archive`))
  return { done: ok.length, undo: () => eachAtOnce(ok, (c) => api('POST', `${base}/cards/${c.id}/restore`)), error }
}

export async function setDueOnCards(base: string, cards: CardData[], due: number): Promise<Outcome> {
  const changed = cards.filter((c) => (c.due_at ?? null) !== due)
  const { ok, error } = await settle(changed, (c) => api('PATCH', `${base}/cards/${c.id}`, { due_at: due }))
  return { done: cards.length, undo: () => eachAtOnce(ok, (c) => api('PATCH', `${base}/cards/${c.id}`, { due_at: c.due_at ?? null })), error }
}

export async function completeCards(base: string, cards: CardData[]): Promise<Outcome> {
  const open = cards.filter((c) => !c.done)
  const repeated = new Set<number>()
  const { ok, error } = await settle(open, async (c) => {
    const res = await api<{ repeated?: unknown } | null>('PATCH', `${base}/cards/${c.id}`, doneBody(true))
    if (res?.repeated) repeated.add(c.id)
  })
  const undo = () =>
    eachAtOnce(ok, (c) => (repeated.has(c.id) ? api('POST', `${base}/cards/${c.id}/repeat/undo`) : api('PATCH', `${base}/cards/${c.id}`, doneBody(false))))
  return { done: cards.length, undo, error }
}

export async function runAll(steps: (() => Promise<Outcome>)[]): Promise<Outcome> {
  const undos: Undo[] = []
  let done = 0
  for (const step of steps) {
    const o = await step()
    undos.push(o.undo)
    done = Math.max(done, o.done)
    if (o.error) return { done, undo: () => undoAll(undos), error: o.error }
  }
  return { done, undo: () => undoAll(undos), error: null }
}

async function undoAll(undos: Undo[]) {
  let failed: unknown = null
  for (const u of [...undos].reverse()) await u().catch((e: unknown) => (failed = failed ?? e))
  if (failed) throw failed
}
