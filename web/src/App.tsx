import { useEffect, useRef, useState } from 'react'
import type { Branch, Event, ReplayView, Run, SearchHit, Stats } from './types'
import { label, pad, scenarios, short } from './types'
import { post, request, useRead, useRecorder } from './api'
import { PAGE, pageFor } from './trace'
import { Icon, Wordmark } from './components/Icons'
import { Archive, Fork, Modal } from './components/Experiments'
import { CausalGraph } from './components/CausalGraph'
import { Timeline } from './components/Timeline'
import { Inspector } from './components/Inspector'
import { Comparison } from './components/Comparison'
import { Query } from './components/Query'

type WorkspaceProps = {
  run: Run
  runs: Run[]
  branches: Branch[]
  revision: number
  created: (b: Branch) => void
  compare: boolean
}
const noEvents: Event[] = []

function Workspace({ run, runs, branches, revision, created, compare }: WorkspaceProps) {
  const branch = branches.find((b) => b.id === run.id)
  const url = '/api/runs/' + encodeURIComponent(run.id)
  const [mode, setMode] = useState(compare ? 'Compare' : 'Timeline')
  const [position, setPosition] = useState<number | null>(null)
  const [playing, setPlaying] = useState(false)
  const [rate, setRate] = useState(1)
  const [forking, setForking] = useState(false)
  const [error, setError] = useState('')
  const [latency, setLatency] = useState<number>()
  const seek = useRef<number | undefined>(undefined)
  const version = run.sealed ? -1 : revision
  const summary = useRead<Stats>(url + '/stats', version)
  const stats = summary.data
  const total = stats?.events ?? 0
  const cursor = Math.min(total, position ?? total)
  const offset = pageFor(cursor)
  const page = useRead<Event[]>(total ? url + '/events?offset=' + offset + '&limit=' + PAGE : '', version)
  const state = useRead<ReplayView>(stats ? url + '/state?compact=true&cursor=' + cursor : '', version)
  const events = page.data ?? noEvents
  const selected = events[cursor - offset - 1]
  const fail = summary.error || page.error || state.error
  const windowProps = { cursor, offset, events, onSelect: select }
  const jumpJob = useRef<AbortController | null>(null)
  useEffect(() => () => jumpJob.current?.abort(), [])

  function select(n: number) {
    jumpJob.current?.abort()
    setPlaying(false)
    setMode('Timeline')
    const value = Math.max(0, Math.min(n, total))
    if (value !== cursor) seek.current = performance.now()
    setPosition(value)
  }

  async function jump(id: string) {
    const local = events.findIndex((event) => event.id === id)
    if (local >= 0) return select(offset + local + 1)
    jumpJob.current?.abort()
    const controller = (jumpJob.current = new AbortController())
    try {
      const rows = await request<SearchHit[]>(
        url + '/search?q=' + encodeURIComponent(id) + '&limit=' + PAGE,
        { signal: controller.signal },
      )
      const hit = rows.find((row) => row.event.id === id)
      if (!hit) throw new Error('This event is missing from the current execution.')
      if (!controller.signal.aborted) select(hit.cursor)
    } catch (e) {
      if (!controller.signal.aborted) setError(String(e))
    }
  }

  function toggle() {
    if (!total) return
    if (cursor === total && !playing) select(0)
    setPlaying((v) => !v)
  }

  useEffect(() => {
    if (!playing) return
    if (cursor === total || fail) {
      setPlaying(false)
      return
    }
    if (!page.data || !state.data) return
    const timer = window.setTimeout(() => {
      seek.current = performance.now()
      setPosition(cursor + 1)
    }, 750 / rate)
    return () => window.clearTimeout(timer)
  }, [playing, rate, cursor, total, state.data, page.data, fail])

  useEffect(() => {
    const start = seek.current
    if (!state.data || !page.data || start === undefined) return
    // Approximate a paint opportunity after React committed both event and state.
    let id = requestAnimationFrame(() => {
      id = requestAnimationFrame(() => {
        if (seek.current !== start) return
        const duration = performance.measure('chronos.seek', { start }).duration
        setLatency(duration)
        performance.clearMeasures('chronos.seek')
        seek.current = undefined
      })
    })
    return () => cancelAnimationFrame(id)
  }, [state.data, page.data])

  useEffect(() => {
    function key(e: KeyboardEvent) {
      if (mode !== 'Timeline' || e.ctrlKey || e.altKey || e.metaKey || document.querySelector('dialog[open]'))
        return
      if (
        e.target instanceof HTMLElement &&
        (e.target.isContentEditable || e.target.matches('input, textarea, select'))
      )
        return
      switch (e.key) {
        case 'ArrowLeft':
          select(cursor - 1)
          break
        case 'ArrowRight':
          select(cursor + 1)
          break
        case 'Home':
          select(0)
          break
        case 'End':
          select(total)
          break
        case ' ':
          if (e.target instanceof HTMLButtonElement) return
          toggle()
          break
        case '/':
          document.getElementById('search')?.focus()
          break
        default:
          return
      }
      e.preventDefault()
    }
    window.addEventListener('keydown', key)
    return () => window.removeEventListener('keydown', key)
  })

  return (
    <main>
      <header className="run-head">
        <div>
          <h1>{branch?.label || label(run.scenario)}</h1>
          <small>
            {short(run.id)} · {branch ? 'model replay' : run.sealed ? 'sealed recording' : 'recording'} ·{' '}
            {total.toLocaleString()} events
          </small>
        </div>
        <div className="tools">
          <nav>
            {['Timeline', 'Compare', 'CQL']
              .filter((name) => name === 'Timeline' || (run.sealed && (name !== 'CQL' || stats?.lab_enabled)))
              .map((name) => (
                <button
                  key={name}
                  aria-pressed={name === mode}
                  onClick={() => {
                    setPlaying(false)
                    setMode(name)
                  }}
                >
                  {name}
                </button>
              ))}
          </nav>
          {stats?.lab_enabled && stats.forkable && (
            <button
              className="primary"
              onClick={() => {
                setPlaying(false)
                setForking(true)
              }}
            >
              <Icon name="fork" />
              Fork
            </button>
          )}
        </div>
      </header>
      {branch && (
        <div className="provenance">
          Simulation · parent {short(branch.parent_id)} @ #{branch.cursor} · {branch.intervention.kind} ={' '}
          {JSON.stringify(branch.intervention.value)}
        </div>
      )}
      {stats && !stats.lab_enabled && (
        <p className="provenance">
          Experiments are disabled on this host. Run the local lab to fork a checkout.
        </p>
      )}
      {stats && !stats.forkable && stats.lab_enabled && (
        <p className="provenance">
          {run.sealed
            ? 'Forking requires a supported checkout. Record wrong total, normal, duplicate or job failure.'
            : 'Waiting for the recording to seal before testing fork support.'}
        </p>
      )}
      {(fail || error) && <p role="alert">{fail || error}</p>}
      {!stats && !fail && <p className="empty">Opening recording…</p>}
      {stats && mode === 'Timeline' && (
        <>
          <section className="transport" aria-label="Playback">
            <button aria-label="First event" className="icon" disabled={!cursor} onClick={() => select(0)}>
              <Icon name="start" />
            </button>
            <button
              aria-label="Previous event"
              className="icon"
              disabled={!cursor}
              onClick={() => select(cursor - 1)}
            >
              <Icon name="back" />
            </button>
            <button
              aria-label={playing ? 'Pause' : 'Play'}
              className="icon play"
              disabled={!total}
              onClick={toggle}
            >
              <Icon name={playing ? 'pause' : 'play'} />
            </button>
            <button
              aria-label="Next event"
              className="icon"
              disabled={cursor === total}
              onClick={() => select(cursor + 1)}
            >
              <Icon name="next" />
            </button>
            <button
              aria-label="Last event"
              className="icon"
              disabled={cursor === total}
              onClick={() => select(total)}
            >
              <Icon name="end" />
            </button>
            <select aria-label="Playback rate" value={rate} onChange={(e) => setRate(Number(e.target.value))}>
              {[0.5, 1, 2, 4].map((n) => (
                <option key={n} value={n}>
                  {n}×
                </option>
              ))}
            </select>
            <div className="scrub">
              <div style={{ width: (total ? (cursor / total) * 100 : 0) + '%' }} />
              <input
                aria-label="Replay position"
                type="range"
                min="0"
                max={total}
                value={cursor}
                onChange={(e) => select(Number(e.target.value))}
              />
            </div>
            <output>
              <strong>{pad(cursor)}</strong> / {pad(total)}
            </output>
          </section>
          <CausalGraph {...windowProps} />
          <div className="panes">
            <Timeline {...windowProps} url={url} total={total} />
            <Inspector
              url={url}
              cursor={cursor}
              event={selected}
              state={state.data}
              stats={stats}
              onSelect={select}
              jump={jump}
              latency={latency}
            />
          </div>
        </>
      )}
      {mode === 'Compare' && (
        <Comparison current={run} runs={runs} branches={branches} branch={branch} onSelect={select} />
      )}
      {mode === 'CQL' && <Query url={url} />}
      {forking && stats && (
        <Fork
          url={url}
          cursor={cursor === total ? 0 : cursor}
          stats={stats}
          created={created}
          close={() => setForking(false)}
        />
      )}
    </main>
  )
}

export function App() {
  const { live, revision, refresh } = useRecorder()
  const [scenario, setScenario] = useState('wrong_total')
  const [selected, setSelected] = useState('')
  const [compare, setCompare] = useState(false)
  const [recording, setRecording] = useState(false)
  const [error, setError] = useState('')
  const [help, setHelp] = useState(false)
  const history = useRead<Run[]>('/api/runs', revision)
  const tree = useRead<Branch[]>('/api/branches', revision)
  const runs = history.data ?? []
  const branches = tree.data ?? []
  const run = selected ? runs.find((item) => item.id === selected) : runs[0]
  useEffect(() => {
    if (!selected && run) setSelected(run.id)
  }, [selected, run])
  useEffect(() => {
    if (!run || run.sealed) return
    const timer = window.setTimeout(refresh, 2000)
    return () => window.clearTimeout(timer)
  }, [run, revision, refresh])

  function open(id: string, comparison = false) {
    setCompare(comparison)
    setSelected(id)
  }
  async function record() {
    setRecording(true)
    setError('')
    try {
      const result = await post<{ run_id: string }>('/demo/run', { scenario })
      open(result.run_id)
      refresh()
    } catch (e) {
      setError(String(e))
    } finally {
      setRecording(false)
    }
  }
  return (
    <div className="studio">
      <header className="masthead">
        <Wordmark />
        <div className="controls">
          <select
            aria-label="Scenario"
            id="scenario"
            value={scenario}
            onChange={(e) => setScenario(e.target.value)}
          >
            {scenarios.map((s) => (
              <option value={s} key={s}>
                {label(s)}
              </option>
            ))}
          </select>
          <button className="record" disabled={recording} onClick={record}>
            <i />
            {recording ? 'Recording…' : 'Record'}
          </button>
        </div>
        <div className="live">
          <i className={live ? 'connected' : ''} />
          {live ? 'Recorder connected' : 'Reconnecting…'}
        </div>
        <button
          aria-label="Keyboard shortcuts"
          title="Keyboard shortcuts"
          className="icon"
          onClick={() => setHelp(true)}
        >
          <Icon name="key" />
        </button>
      </header>
      {(error || history.error || tree.error) && (
        <p role="alert">
          {error || history.error || tree.error}
          <button
            onClick={() => {
              setError('')
              refresh()
            }}
          >
            Dismiss & retry
          </button>
        </p>
      )}
      <div className="workbench">
        <Archive runs={runs} branches={branches} selected={run?.id ?? ''} open={open} />
        {run ? (
          <Workspace
            key={run.id}
            run={run}
            runs={runs}
            branches={branches}
            compare={compare}
            revision={revision}
            created={(branch) => {
              open(branch.id, true)
              refresh()
            }}
          />
        ) : (
          <main className="welcome">
            {history.data && !selected ? (
              <>
                <small>01 / FIRST RECORDING</small>
                <h1>Trace a checkout.</h1>
                <p>
                  Start with <b>wrong total</b> to follow a missing discount across services. Pause at a price
                  change, inspect the source and test another value in a local simulation.
                </p>
                <button className="record" disabled={recording} onClick={record}>
                  <i />
                  {recording ? 'Recording…' : 'Record ' + label(scenario)}
                </button>
              </>
            ) : (
              <p>{history.error ? 'Unable to open archive.' : 'Opening execution…'}</p>
            )}
          </main>
        )}
      </div>
      <footer>
        <span>Chronos Studio</span>
        <span>Replay applies stored effects. External calls stay recorded.</span>
      </footer>
      {help && (
        <Modal title="Timeline shortcuts" close={() => setHelp(false)}>
          <dl>
            <dt>← / →</dt>
            <dd>Move one event</dd>
            <dt>Home / End</dt>
            <dd>Start / finish</dd>
            <dt>Space</dt>
            <dd>Play or pause outside controls</dd>
            <dt>/</dt>
            <dd>Search the execution</dd>
            <dt>⌘ / Ctrl + Enter</dt>
            <dd>Execute in CQL</dd>
          </dl>
        </Modal>
      )}
    </div>
  )
}
