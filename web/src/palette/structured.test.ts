import { describe, expect, it } from 'vitest'
import { matching, parseStructured } from '@/palette/structured'
import type { BoardPerson, Label, ListData } from '@/board/types'

const labels: Label[] = [
  { id: 1, name: 'bug', color: 1 },
  { id: 2, name: 'urgent', color: 2 },
]
const people: BoardPerson[] = [
  { id: 10, name: 'Trung Ngô', email: 'trung@a.example', role: 'member', access: true },
  { id: 11, name: 'Mai Tran', email: 'mai@a.example', role: 'owner', access: true },
]
const now = new Date(2026, 10, 30, 9)
const day = 86_400
const at = now.getTime() / 1000
const lists: ListData[] = [
  {
    id: 1,
    title: 'Backlog',
    position: 'a',
    cards: [
      { id: 21, title: 'Fix login', position: 'a', labels: [1], members: [11], due_at: at - day },
      { id: 22, title: 'Fix footer', position: 'b', labels: [1], due_at: at + day },
      { id: 23, title: 'Write copy', position: 'c', labels: [2], members: [11], due_at: at - day, done: true },
    ],
  },
  { id: 2, title: 'Doing', position: 'b', cards: [{ id: 24, title: 'Deploy', position: 'a', labels: [1], due_at: at - day }] },
  { id: 3, title: 'Done', position: 'c', cards: [] },
]

describe('structured commands', () => {
  it('reads the cards to change and what to do with them', () => {
    const cmd = parseStructured('move #bug overdue in backlog to Doing assign @trung', lists, labels, people, now)!
    expect(cmd.problems).toEqual([])
    expect(cmd.filter).toMatchObject({ labels: [1], overdue: true, list: 1 })
    expect(cmd.actions).toMatchObject({ move: 2, members: [10] })
    expect(matching(lists, cmd.filter, 11, now).map((c) => c.id)).toEqual([21])
  })

  it('labels, sets a due date, completes or archives the matching cards', () => {
    const cmd = parseStructured('label #urgent due ^tomorrow done fix', lists, labels, people, now)!
    expect(cmd.actions).toMatchObject({ labels: [2], due: Math.floor(new Date(2026, 11, 1, 12).getTime() / 1000), done: true })
    expect(matching(lists, cmd.filter, 11, now).map((c) => c.id)).toEqual([21, 22])
    expect(parseStructured('archive @me', lists, labels, people, now)!.filter.mine).toBe(true)
    expect(matching(lists, parseStructured('archive @me', lists, labels, people, now)!.filter, 11, now).map((c) => c.id)).toEqual([21, 23])
  })

  it('takes a list name that is also a command word', () => {
    expect(parseStructured('move #bug to Done', lists, labels, people, now)!.actions).toMatchObject({ move: 3, done: false })
  })

  it('explains what it cannot understand', () => {
    expect(parseStructured('Fix login', lists, labels, people, now)).toBeNull()
    expect(parseStructured('move #nope to Nowhere', lists, labels, people, now)!.problems).toEqual(['label:nope', 'list:Nowhere'])
    expect(parseStructured('move #bug', lists, labels, people, now)!.problems).toEqual(['target'])
    expect(parseStructured('assign @nobody', lists, labels, people, now)!.problems).toEqual(['person:nobody'])
    expect(parseStructured('archive', lists, labels, people, now)!.problems).toEqual(['scope'])
    expect(parseStructured('done', lists, labels, people, now)!.problems).toEqual(['scope'])
    expect(parseStructured('move #bug to Do', lists, labels, people, now)!.problems).toEqual(['listAmbiguous:Do'])
    expect(parseStructured('move #bug to', lists, labels, people, now)!.problems).toEqual(['target'])
    expect(parseStructured('assign @me #bug', lists, labels, people, now, 11)!.actions.members).toEqual([11])
  })
})
