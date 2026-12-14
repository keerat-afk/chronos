import { useState } from 'react'
import { useRead } from '../api'
import type { Branch, ComparisonData, Event, Run } from '../types'
import { eventTone, label, short } from '../types'
import { PAGE } from '../trace'

type Props = {
  runs: Run[]
  branches: Branch[]
  current: Run
  branch?: Branch
  onSelect: (n: number) => void
}

function MinimumChanges({ branch, onSelect }: { branch: Branch; onSelect: Props['onSelect'] }) {
  const minimum = branch.minimum
  if (!minimum) return null
  return (
    <div className="witness">
      <h3>Minimum changes from root for this final state</h3>
      <p>
        {minimum.minimum_size} {minimum.minimum_size === 1 ? 'edit' : 'edits'} · {minimum.trials}{' '}
        {minimum.trials === 1 ? 'trial' : 'trials'} · root {short(branch.root_id)}
      </p>
      {minimum.sets.map((set, i) => (
        <code key={i}>
          {set.map((change) => change.kind + ' = ' + JSON.stringify(change.value)).join(', ') ||
            'Original plan'}
        </code>
      ))}
      <p className="note">The engine tested subsets of the edited decisions in the checkout model.</p>
      {branch.control_path?.length ? <p>Control model · {branch.control_path.join(' → ')}</p> : null}
      {branch.branch_path?.length ? (
        <p>
          Branch path ·{' '}
          {branch.branch_path.map((n, i) => (
            <span key={n}>
              {i > 0 ? ' → ' : ''}
              <button className="link" onClick={() => onSelect(n)}>
                #{n}
              </button>
            </span>
          ))}
        </p>
      ) : null}
      {branch.model_sha256 && (
        <small>
          {branch.model} · SHA256 {branch.model_sha256}
        </small>
      )}
    </div>
  )
}

function Track({ id, offset, onSelect }: { id: string; offset: number; onSelect?: (n: number) => void }) {
  const page = useRead<Event[]>(
    '/api/runs/' + encodeURIComponent(id) + '/events?offset=' + offset + '&limit=' + PAGE,
  )
  return (
    <div className="track">
      {page.error && <span role="alert">{page.error}</span>}
      {page.data?.map((event, i) => {
        const title = '#' + (i + 1 + offset) + ' ' + event.service + ' / ' + label(event.kind)
        const marker = <i className={'marker ' + eventTone(event)} title={title} />
        return onSelect ? (
          <button key={event.id} title={title} aria-label={title} onClick={() => onSelect(offset + i + 1)}>
            {marker}
          </button>
        ) : (
          <span key={event.id}>{marker}</span>
        )
      })}
    </div>
  )
}

export function Comparison({ runs, current, branch, branches, onSelect }: Props) {
  const [baseline, setBaseline] = useState('')
  const [changesOnly, setChangesOnly] = useState(false)
  const [filter, setFilter] = useState('')
  const others = runs.filter((r) => r.id !== current.id && r.sealed)
  const leftId =
    baseline || branch?.parent_id || others.find((run) => run.scenario === 'normal')?.id || others[0]?.id
  const comparison = useRead<ComparisonData>(
    leftId ? '/api/runs/' + encodeURIComponent(leftId) + '/compare/' + encodeURIComponent(current.id) : '',
  )
  const result = comparison.data
  const keys = result ? Array.from(new Set([...Object.keys(result.left), ...Object.keys(result.right)])) : []
  const changed = new Map(result?.changes.map((c) => [c.key, c]))
  const shown = keys.filter((key) => key.includes(filter) && (!changesOnly || changed.has(key)))
  const at = result?.first_divergence
  const offset = Math.max(0, (at ?? 1) - 9)
  const names = new Map(branches.map((b) => [b.id, b.label]))
  const name = (r: Run) => (names.get(r.id) || label(r.scenario)) + ' / ' + short(r.id)
  const value = (state: Record<string, unknown>, key: string, present?: boolean) =>
    (present ?? Object.hasOwn(state, key)) ? JSON.stringify(state[key]) : <em>Absent</em>
  if (!leftId)
    return <p className="empty">Record a second run or create a branch to compare final outcomes.</p>
  return (
    <section className="comparison">
      <div className="line">
        <label>
          Baseline{' '}
          <select value={leftId} aria-label="Baseline run" onChange={(e) => setBaseline(e.target.value)}>
            {others.map((run) => (
              <option key={run.id} value={run.id}>
                {name(run)}
              </option>
            ))}
          </select>
        </label>
        <span>→</span>
        <strong>{name(current)}</strong>
      </div>
      {result ? (
        <>
          <h2>
            {changed.size} changed {changed.size === 1 ? 'key' : 'keys'}
          </h2>
          <p>{result.explanation}</p>
          {at != null && (
            <button className="link" onClick={() => onSelect(at)}>
              Go to first divergence · #{at} →
            </button>
          )}
          {branch && branch.parent_id === leftId && <MinimumChanges branch={branch} onSelect={onSelect} />}
          <h3>
            Event sequence · up to {PAGE} entries starting at #{offset + 1}
          </h3>
          <div className="track-row">
            Baseline
            <Track id={leftId} offset={offset} />
          </div>
          <div className="track-row">
            Current
            <Track id={current.id} offset={offset} onSelect={onSelect} />
          </div>
          <div className="line">
            <h3>Final state</h3>
            <label>
              <input
                type="checkbox"
                checked={changesOnly}
                onChange={(e) => setChangesOnly(e.target.checked)}
              />{' '}
              Changes only
            </label>
            {keys.length > 100 && (
              <input
                type="search"
                placeholder="Filter keys"
                value={filter}
                onChange={(e) => setFilter(e.target.value)}
              />
            )}
          </div>
          <table>
            <thead>
              <tr>
                <th>Key</th>
                <th>Baseline</th>
                <th>Current</th>
              </tr>
            </thead>
            <tbody>
              {shown.slice(0, 100).map((key) => (
                <tr key={key} className={changed.has(key) ? 'highlight' : ''}>
                  <td>{key}</td>
                  <td>{value(result.left, key, changed.get(key)?.before_present)}</td>
                  <td>{value(result.right, key, changed.get(key)?.after_present)}</td>
                </tr>
              ))}
            </tbody>
          </table>
          {shown.length > 100 && (
            <p>First 100 of {shown.length} matching keys. Refine the filter to see more.</p>
          )}
        </>
      ) : (
        <p>{comparison.error || 'Comparing…'}</p>
      )}
    </section>
  )
}
