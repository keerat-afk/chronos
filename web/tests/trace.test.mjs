import test from 'node:test'
import assert from 'node:assert/strict'
import { executionTree, framesFor, pageFor, PAGE, serviceLinks, sourceOf } from '../src/trace.ts'

test('a replay cursor refers to the last event already applied', () => {
  assert.deepEqual([0, 1, PAGE, PAGE + 1, 2 * PAGE, 2 * PAGE + 1].map(pageFor), [
    0,
    0,
    0,
    PAGE,
    PAGE,
    2 * PAGE,
  ])
})
test('service links count recorded remote edges, omitting parents outside the page', () => {
  const events = [
    { id: '1', service: 'gateway', parents: [] },
    { id: '2', service: 'gateway', parents: ['1', 'missing'] },
    { id: '3', service: 'worker', parents: ['1', '2'] },
  ]
  assert.deepEqual(serviceLinks(events), [{ from: 'gateway', to: 'worker', count: 2 }])
})
test('overlapping asynchronous frames are paired by call and trace, not a stack pop', () => {
  const call = (id, kind = 'function_call', trace_id = 't') => ({
    kind,
    service: 'w',
    trace_id,
    detail: { call_id: id, function: id },
  })
  const ret = (id) => call(id, 'function_return')
  const frames = framesFor([
    call('x'),
    call('y'),
    call('x', 'function_return', 'other'),
    ret('x'),
    ret('y'),
    call('z'),
    ret('z'),
    call('open'),
  ])
  assert.deepEqual(
    frames.map(({ name, start, end, lane }) => [name, start, end, lane]),
    [
      ['x', 0, 3, 0],
      ['y', 1, 4, 1],
      ['z', 5, 6, 0],
    ],
  )
})
test('source view renders captured lines only', () => {
  assert.equal(sourceOf({ detail: {} }), undefined)
  const source = { file: 'a.rs', line: 12, start_line: 11, snippet: 'x\ny' }
  assert.deepEqual(sourceOf({ detail: { source } })?.lines, ['x', 'y'])
})
test('runs with identical labels stay distinct in a branch of a branch', () => {
  const runs = ['d', 'c', 'b', 'a'].map((id) => ({ id }))
  const branches = [
    { id: 'd', parent_id: 'c', label: 'edit' },
    { id: 'c', parent_id: 'a', label: 'edit' },
  ]
  assert.deepEqual(
    executionTree(runs, branches).map(({ run, depth }) => [run.id, depth]),
    [
      ['b', 0],
      ['a', 0],
      ['c', 1],
      ['d', 2],
    ],
  )
})
