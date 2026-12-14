import { useState } from 'react'
import { useRead } from '../api'
import { sourceOf } from '../trace'
import type { Event, Explanation, Finding, ReplayView, Stats } from '../types'
import { label, short } from '../types'

type Props = {
  url: string
  cursor: number
  event?: Event
  stats: Stats
  state?: ReplayView
  latency?: number
  onSelect: (n: number) => void
  jump: (id: string) => void
}

function Source({ event }: { event?: Event }) {
  const source = event && sourceOf(event)
  return source ? (
    <div className="source">
      <p>
        {source.file} · line {source.line}
      </p>
      <pre>
        {source.lines.map((text, i) => {
          const line = source.start_line + i
          return (
            <span key={line} className={source.line === line ? 'highlight' : ''}>
              <i>{line}</i>
              {text}
              {'\n'}
            </span>
          )
        })}
      </pre>
    </div>
  ) : (
    <p className="empty">No source captured for this event.</p>
  )
}

function Storage({ url, stats, latency, onSelect }: Props) {
  const [check, setCheck] = useState(0)
  const result = useRead<unknown>(check ? url + '/verify' : '', check)
  return (
    <>
      <dl>
        <dt>Events</dt>
        <dd>{stats.events.toLocaleString()}</dd>
        <dt>Payload</dt>
        <dd>{stats.raw_bytes.toLocaleString()} B</dd>
        <dt>Compressed</dt>
        <dd>{stats.compressed_bytes.toLocaleString()} B</dd>
        <dt>Ratio</dt>
        <dd>{stats.compressed_bytes ? (stats.raw_bytes / stats.compressed_bytes).toFixed(2) + '×' : '—'}</dd>
        <dt>Last seek</dt>
        <dd>{latency !== undefined ? latency.toFixed(1) + ' ms' : 'Move the playhead to measure'}</dd>
        <dt>Checkpoints</dt>
        <dd>{stats.checkpoints.toLocaleString()}</dd>
      </dl>
      <p className="note">
        Seek includes HTTP, reconstruction and browser rendering. Payload sizes exclude database overhead.
      </p>
      <div className="line">
        <select aria-label="Jump to checkpoint" value="" onChange={(e) => onSelect(Number(e.target.value))}>
          <option disabled value="">
            Go to checkpoint
          </option>
          {stats.cursors.map((n) => (
            <option key={n} value={n}>
              #{n}
            </option>
          ))}
        </select>
        <button className="outlined" disabled={!stats.sealed} onClick={() => setCheck((v) => v + 1)}>
          Verify replay
        </button>
      </div>
      {!stats.sealed && <p className="note">Verification requires a sealed recording.</p>}
      {stats.cursors_truncated && (
        <p className="note">
          First {stats.cursors.length} checkpoint positions listed. Use the slider to navigate beyond them.
        </p>
      )}
      {check > 0 && (
        <pre>{result.error ?? (result.data ? JSON.stringify(result.data, null, 2) : 'Verifying…')}</pre>
      )}
    </>
  )
}

function Investigation({ url, cursor, jump, stats }: Props) {
  const findings = useRead<Finding[]>(url + '/findings', stats.events)
  const result = useRead<Explanation>(cursor > 0 ? url + '/explain?cursor=' + cursor : '')
  const data = result.data
  const link = (id: string) => (
    <button key={id} className="link" onClick={() => jump(id)} title={id}>
      {short(id)}
    </button>
  )
  return (
    <div className="investigation">
      <h3>Run findings</h3>
      {findings.error && <p role="alert">{findings.error}</p>}
      {findings.data?.map((item, i) => (
        <div className="finding" key={i}>
          <button onClick={() => jump(item.root_event)}>{label(item.kind)} ↗</button>
          <p>{item.summary}</p>
          Root {link(item.root_event)} · Evidence {item.evidence.map(link)}
        </div>
      ))}
      {!findings.data?.length && !findings.error && (
        <p>{findings.data ? 'No findings in this run.' : 'Checking…'}</p>
      )}
      <h3>Evidence at #{cursor}</h3>
      {data ? (
        <>
          <p>{data.summary}</p>
          <p>Confidence · {data.confidence}</p>
          <p>{data.evidence.map(link)}</p>
          {data.edges.slice(0, 100).map(({ from, to, kind }, i) => (
            <div key={i}>
              {link(from)} → {link(to)} · {label(kind)}
            </div>
          ))}
          {data.edges.length > 100 && (
            <p>
              First 100 links shown. Run INFLUENCES {cursor} in CQL for all {data.edges.length} links.
            </p>
          )}
          {data.alternatives.length > 0 && <h3>Other explanations</h3>}
          {data.alternatives.map((text, i) => (
            <p key={i}>{text}</p>
          ))}
        </>
      ) : (
        <p>{result.error || (cursor ? 'Reconstructing…' : 'Choose an event.')}</p>
      )}
    </div>
  )
}

function StateTable({ state, event }: Pick<Props, 'state' | 'event'>) {
  const [filter, setFilter] = useState('')
  const [page, setPage] = useState(0)
  if (!state) return <p className="empty">Restoring…</p>
  const keys = Object.keys(state.state)
  const matches = keys.filter((key) => key.includes(filter))
  const count = 100
  const start = Math.min(page, Math.max(0, Math.ceil(matches.length / count) - 1)) * count
  const changed = event?.effect && event.service + '/' + event.effect.key
  return (
    <>
      <p className="note">
        {keys.length} keys · checkpoint #{state.checkpoint_cursor} + {state.cursor - state.checkpoint_cursor}{' '}
        events
      </p>
      {keys.length > count || filter ? (
        <input
          type="search"
          placeholder="Filter keys"
          value={filter}
          onChange={(e) => {
            setFilter(e.target.value)
            setPage(0)
          }}
        />
      ) : null}
      {matches.slice(start, start + count).map((key) => (
        <div key={key} className={'state-row ' + (changed === key ? 'highlight' : '')}>
          <span>{key}</span>
          <code>{JSON.stringify(state.state[key])}</code>
        </div>
      ))}
      {matches.length > count && (
        <div className="pager">
          <button disabled={!start} onClick={() => setPage(start / count - 1)}>
            ← Prev
          </button>
          <small>
            {start + 1}–{Math.min(start + count, matches.length)} of {matches.length}
          </small>
          <button disabled={start + count >= matches.length} onClick={() => setPage(start / count + 1)}>
            Next →
          </button>
        </div>
      )}
      {!matches.length && (
        <p className="empty">{filter ? 'No matching keys.' : 'No state at this position.'}</p>
      )}
    </>
  )
}

export function Inspector(props: Props) {
  const [mode, setMode] = useState('State')
  const { event, cursor, jump } = props
  return (
    <section id="state-inspector">
      <div className="strip">
        <nav>
          {['State', 'Event', 'Source', 'Evidence', 'Storage'].map((name) => (
            <button key={name} aria-pressed={name === mode} onClick={() => setMode(name)}>
              {name}
            </button>
          ))}
        </nav>
      </div>
      <div className="inspection" key={mode}>
        <div className="context">
          #{cursor} · {event ? event.service + ' / ' + label(event.kind) : 'Initial state'}
        </div>
        {mode === 'State' && <StateTable {...props} />}
        {mode === 'Source' && <Source event={event} />}
        {mode === 'Evidence' && <Investigation {...props} />}
        {mode === 'Storage' && <Storage {...props} />}
        {mode === 'Event' &&
          (event ? (
            <>
              <p className="note">
                {event.external ? 'Recorded external result · no request is repeated' : 'Recorded event'}
              </p>
              {event.parents.length > 0 && (
                <p>
                  Parents{' '}
                  {event.parents.map((id) => (
                    <button key={id} className="link" onClick={() => jump(id)}>
                      {short(id)}
                    </button>
                  ))}
                </p>
              )}
              <pre>{JSON.stringify(event, null, 2)}</pre>
            </>
          ) : (
            <p>Choose an event.</p>
          ))}
      </div>
    </section>
  )
}
