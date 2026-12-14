import { detailOf } from './types.ts'
import type { Event } from './types.ts'

export const PAGE = 96
export const pageFor = (cursor: number) => Math.floor(Math.max(0, cursor - 1) / PAGE) * PAGE

export function sourceOf(event: Event) {
  const source = detailOf(event).source
  if (!source || typeof source !== 'object') return
  const { file, line, start_line, snippet } = source as Record<string, unknown>
  if (
    typeof file === 'string' &&
    typeof line === 'number' &&
    typeof start_line === 'number' &&
    typeof snippet === 'string'
  )
    return { file, line, start_line, lines: snippet.split('\n') }
}

// Non-LIFO returns occur on async workers. Match identifiers, never timestamps.
// Keep unmatched entries out of the flame chart rather than inventing a duration.
export function framesFor(events: Event[]) {
  type Frame = { start: number; end: number; service: string; name: string; lane: number }
  const frames: Frame[] = []
  const pending = new Map<string, Omit<Frame, 'end' | 'lane'>>()
  events.forEach((event, i) => {
    const detail = detailOf(event)
    if (typeof detail.call_id !== 'string') return
    const id = JSON.stringify([event.service, event.trace_id, detail.call_id])
    if (event.kind === 'function_call') {
      pending.set(id, { start: i, service: event.service, name: String(detail.function ?? detail.call_id) })
    } else if (event.kind === 'function_return') {
      const call = pending.get(id)
      if (call) frames.push({ ...call, end: i, lane: 0 })
      pending.delete(id)
    }
  })
  const occupied: number[] = []
  for (const frame of frames.sort((a, b) => a.start - b.start)) {
    let lane = 0
    while (occupied[lane] >= frame.start) lane++
    occupied[lane] = frame.end
    frame.lane = lane
  }
  return frames
}

export function serviceLinks(events: Event[]) {
  const byId = new Map(events.map((event) => [event.id, event.service]))
  const links = new Map<string, { from: string; to: string; count: number }>()
  for (const event of events) {
    for (const parent of event.parents) {
      const from = byId.get(parent)
      if (!from || from === event.service) continue
      const key = JSON.stringify([from, event.service])
      const route = links.get(key) ?? { from, to: event.service, count: 0 }
      route.count++
      links.set(key, route)
    }
  }
  return [...links.values()]
}

import type { Branch, Run } from './types.ts'

// Iterate, so a deep sequence of forks can't exhaust the JS call stack.
// Runs with missing metadata are still discoverable while a refresh is in flight.
export function executionTree(runs: Run[], branches: Branch[]) {
  const byId = new Map(branches.map((b) => [b.id, b]))
  const children = new Map<string, Run[]>()
  const known = new Set(runs.map((r) => r.id))
  const roots: Run[] = []
  for (const run of runs) {
    const parent = byId.get(run.id)?.parent_id
    if (parent && known.has(parent)) {
      if (!children.has(parent)) children.set(parent, [])
      children.get(parent)!.push(run)
    } else roots.push(run)
  }
  const result: { run: Run; branch?: Branch; depth: number }[] = []
  const seen = new Set<string>()
  const stack = [...roots].reverse().map((run) => ({ run, depth: 0 }))
  while (stack.length) {
    const { run, depth } = stack.pop()!
    if (seen.has(run.id)) continue
    seen.add(run.id)
    result.push({ run, depth, branch: byId.get(run.id) })
    for (const child of (children.get(run.id) ?? []).reverse()) stack.push({ run: child, depth: depth + 1 })
  }
  return result
}
