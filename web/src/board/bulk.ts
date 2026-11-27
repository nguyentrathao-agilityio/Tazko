import { api } from '@/http'
import type { CardData, ListData } from '@/board/types'

export type Undo = () => Promise<unknown>

export const eachAtOnce = (cards: CardData[], call: (c: CardData) => Promise<unknown>) => Promise.all(cards.map(call))

function placeOf(lists: ListData[], card: number): { list: number; after: number | null } | null {
  for (const l of lists) {
    const i = l.cards.findIndex((c) => c.id === card)
    if (i >= 0) return { list: l.id, after: i > 0 ? l.cards[i - 1].id : null }
  }
  return null
}

export async function moveCards(base: string, lists: ListData[], cards: CardData[], list: number): Promise<Undo> {
  const before = cards.map((c) => ({ card: c, place: placeOf(lists, c.id) }))
  const moving = new Set(cards.map((c) => c.id))
  const rest = (lists.find((l) => l.id === list)?.cards ?? []).filter((c) => !moving.has(c.id))
  let after: number | null = rest.length ? rest[rest.length - 1].id : null
  for (const c of cards) {
    await api('POST', `${base}/cards/${c.id}/move`, { list_id: list, after })
    after = c.id
  }
  return async () => {
    for (const { card, place } of before) {
      if (place) await api('POST', `${base}/cards/${card.id}/move`, { list_id: place.list, after: place.after })
    }
  }
}

export async function setOnCards(base: string, cards: CardData[], kind: 'labels' | 'members', id: number): Promise<Undo> {
  const changed = cards.filter((c) => !(c[kind] ?? []).includes(id))
  await eachAtOnce(changed, (c) => api('PUT', `${base}/cards/${c.id}/${kind}/${id}`, { on: true }))
  return () => eachAtOnce(changed, (c) => api('PUT', `${base}/cards/${c.id}/${kind}/${id}`, { on: false }))
}

export async function archiveCards(base: string, cards: CardData[]): Promise<Undo> {
  await eachAtOnce(cards, (c) => api('POST', `${base}/cards/${c.id}/archive`))
  return () => eachAtOnce(cards, (c) => api('POST', `${base}/cards/${c.id}/restore`))
}
