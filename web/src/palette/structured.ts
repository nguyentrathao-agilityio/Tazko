import type { BoardPerson, CardData, Label, ListData } from '@/board/types'
import { findLabel, findPeople, fold, parseDate } from '@/board/quickadd'

export type Filter = { labels: number[]; members: number[]; mine: boolean; overdue: boolean; list: number | null; words: string[] }

export type Actions = { move: number | null; labels: number[]; members: number[]; archive: boolean; done: boolean; due: number | null }

export type Structured = { filter: Filter; actions: Actions; problems: string[] }

const VERBS = new Set(['move', 'assign', 'label', 'tag', 'archive', 'done', 'complete', 'due'])

const hasAction = (a: Actions) => a.move !== null || a.labels.length > 0 || a.members.length > 0 || a.archive || a.done || a.due !== null

function findList(lists: ListData[], name: string): ListData | 'ambiguous' | undefined {
  const n = fold(name.trim())
  if (!n) return undefined
  const exact = lists.find((l) => fold(l.title) === n)
  if (exact) return exact
  const starts = lists.filter((l) => fold(l.title).startsWith(n))
  return starts.length > 1 ? 'ambiguous' : starts[0]
}

export function parseStructured(text: string, lists: ListData[], labels: Label[], people: BoardPerson[], now: Date = new Date(), me: number | null = null): Structured | null {
  const words = text.trim().split(/\s+/).filter(Boolean)
  if (!words.some((w) => VERBS.has(fold(w)))) return null
  const filter: Filter = { labels: [], members: [], mine: false, overdue: false, list: null, words: [] }
  const actions: Actions = { move: null, labels: [], members: [], archive: false, done: false, due: null }
  const problems: string[] = []
  let mode: 'filter' | 'assign' | 'label' | 'due' = 'filter'
  let moving = false

  const listAfter = (i: number): [ListData | 'ambiguous' | undefined, number] => {
    for (let k = words.length; k > i; k--) {
      const exact = lists.find((l) => fold(l.title) === fold(words.slice(i, k).join(' ')))
      if (exact) return [exact, k]
    }
    let j = i
    const parts: string[] = []
    while (j < words.length && !VERBS.has(fold(words[j])) && !['to', 'in'].includes(fold(words[j])) && !/^[#@^]/.test(words[j])) parts.push(words[j++])
    return [findList(lists, parts.join(' ')), j]
  }

  for (let i = 0; i < words.length; i++) {
    const raw = words[i]
    const w = fold(raw)
    if (w === 'move') {
      moving = true
      mode = 'filter'
      continue
    }
    if (w === 'assign') {
      mode = 'assign'
      continue
    }
    if (w === 'label' || w === 'tag') {
      mode = 'label'
      continue
    }
    if (w === 'archive') {
      actions.archive = true
      mode = 'filter'
      continue
    }
    if (w === 'done' || w === 'complete') {
      actions.done = true
      mode = 'filter'
      continue
    }
    if (w === 'due') {
      mode = 'due'
      continue
    }
    if ((w === 'to' && moving) || w === 'in') {
      const [list, next] = listAfter(i + 1)
      const named = words.slice(i + 1, next).join(' ')
      if (list === 'ambiguous') problems.push(`listAmbiguous:${named}`)
      else if (!list) problems.push(named ? `list:${named}` : 'target')
      else if (w === 'to') actions.move = list.id
      else filter.list = list.id
      i = next - 1
      mode = 'filter'
      continue
    }
    if (mode === 'due') {
      const due = parseDate(raw.replace(/^\^/, ''), now)
      if (due === null) problems.push(`date:${raw}`)
      else actions.due = due
      mode = 'filter'
      continue
    }
    if (raw.startsWith('#') && raw.length > 1) {
      const l = findLabel(labels, raw.slice(1))
      if (!l) problems.push(`label:${raw.slice(1)}`)
      else (mode === 'label' ? actions.labels : filter.labels).push(l.id)
      continue
    }
    if (raw.startsWith('@') && raw.length > 1) {
      if (fold(raw) === '@me') {
        if (mode !== 'assign') filter.mine = true
        else if (me !== null) actions.members.push(me)
        continue
      }
      const hits = findPeople(people, raw.slice(1))
      if (hits.length !== 1) problems.push(`${hits.length ? 'ambiguous' : 'person'}:${raw.slice(1)}`)
      else (mode === 'assign' ? actions.members : filter.members).push(hits[0].id)
      continue
    }
    if (raw.startsWith('^') && raw.length > 1) {
      const due = parseDate(raw.slice(1), now)
      if (due === null) problems.push(`date:${raw.slice(1)}`)
      else actions.due = due
      continue
    }
    if (w === 'overdue') filter.overdue = true
    else if (w === 'mine' || w === 'my') filter.mine = true
    else if (!['cards', 'card', 'all', 'the'].includes(w)) filter.words.push(w)
  }
  if (moving && actions.move === null && !problems.some((p) => p.startsWith('list') || p === 'target')) problems.push('target')
  if (!hasAction(actions) && !problems.length) problems.push('action')
  const scoped = filter.labels.length || filter.members.length || filter.mine || filter.overdue || filter.list !== null || filter.words.length
  if (!scoped && !problems.length) problems.push('scope')
  return { filter, actions, problems }
}

export function matching(lists: ListData[], f: Filter, me: number, now: Date = new Date()): CardData[] {
  const at = now.getTime() / 1000
  return lists
    .filter((l) => f.list === null || l.id === f.list)
    .flatMap((l) => l.cards)
    .filter(
      (c) =>
        f.labels.every((id) => c.labels?.includes(id)) &&
        f.members.every((id) => c.members?.includes(id)) &&
        (!f.mine || Boolean(c.members?.includes(me))) &&
        (!f.overdue || (c.due_at != null && c.due_at < at && !c.done)) &&
        f.words.every((w) => fold(c.title).includes(w)),
    )
}
