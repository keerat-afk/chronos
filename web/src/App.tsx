import { useCallback, useEffect, useMemo, useState } from 'react'
import type { Event, Finding, ReplayView, Run } from './types'
import { eventTone, label, scenarios, short } from './types'
import { CausalGraph } from './components/CausalGraph'
import { Timeline } from './components/Timeline'
import { Topology } from './components/Topology'
import { Comparison } from './components/Comparison'

async function getJson<T>(url: string, options?: RequestInit): Promise<T> {
  const response = await fetch(url, options)
  if (!response.ok) throw new Error(await response.text())
  return response.json() as Promise<T>
}

export function App() {
  const [runs, setRuns] = useState<Run[]>([])
  const [selectedId, setSelectedId] = useState('')
  const [events, setEvents] = useState<Event[]>([])
  const [findings, setFindings] = useState<Finding[]>([])
  const [view, setView] = useState<ReplayView | null>(null)
  const [cursor, setCursor] = useState(0)
  const [scenario, setScenario] = useState<(typeof scenarios)[number]>('normal')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [revision, setRevision] = useState(0)
  const [baselineEvents, setBaselineEvents] = useState<Event[]>([])
  const [live, setLive] = useState(false)

  const selectedRun = runs.find(run => run.id === selectedId)
  const baseline = runs.find(run => run.scenario === 'normal' && run.id !== selectedId)
  const selectedEvent = cursor > 0 ? events[cursor - 1] : undefined
  const activeEvents = useMemo(() => events.slice(0, cursor), [events, cursor])
  const evidence = useMemo(() => new Set(findings.flatMap(finding => finding.evidence)), [findings])
  const serviceCount = useMemo(() => new Set(events.map(event => event.service)).size, [events])
  const edgeCount = useMemo(() => events.reduce((sum, event) => sum + event.parents.length, 0), [events])
  const timeSpan = useMemo(() => {
    if (events.length < 2) return '—'
    let earliest = Infinity
    let latest = 0
    for (const event of events) {
      earliest = Math.min(earliest, event.time_ms)
      latest = Math.max(latest, event.time_ms)
    }
    return (latest - earliest) + ' ms'
  }, [events])

  const refreshRuns = useCallback(async () => {
    try {
      const data = await getJson<Run[]>('/api/runs')
      setRuns(data)
      setSelectedId(current => current || data[0]?.id || '')
    } catch (cause) {
      setError(String(cause))
    }
  }, [])

  useEffect(() => { void refreshRuns() }, [refreshRuns, revision])
  useEffect(() => {
    let stopped = false
    let socket: WebSocket | undefined
    let retry: number | undefined
    const connect = () => {
      socket = new WebSocket((location.protocol === 'https:' ? 'wss' : 'ws') + '://' + location.host + '/api/ws')
      socket.onopen = () => { setLive(true); setError(''); setRevision(value => value + 1) }
      socket.onclose = () => { setLive(false); if (!stopped) retry = window.setTimeout(connect, 1000) }
      socket.onmessage = () => setRevision(value => value + 1)
    }
    connect()
    return () => { stopped = true; window.clearTimeout(retry); socket?.close() }
  }, [])
  useEffect(() => {
    if (!selectedId) { setEvents([]); setFindings([]); return }
    let cancelled = false
    Promise.all([
      getJson<Event[]>('/api/runs/' + selectedId + '/events'),
      getJson<Finding[]>('/api/runs/' + selectedId + '/findings')
    ]).then(([nextEvents, nextFindings]) => {
      if (cancelled) return
      setEvents(nextEvents)
      setFindings(nextFindings)
      setCursor(previous => previous === 0 || previous > nextEvents.length ? nextEvents.length : previous)
    }).catch(cause => { if (!cancelled) setError(String(cause)) })
    return () => { cancelled = true }
  }, [selectedId, revision])
  useEffect(() => {
    if (!selectedId) { setView(null); return }
    let cancelled = false
    getJson<ReplayView>('/api/runs/' + selectedId + '/state?cursor=' + cursor)
      .then(next => { if (!cancelled) setView(next) })
      .catch(cause => { if (!cancelled) setError(String(cause)) })
    return () => { cancelled = true }
  }, [selectedId, cursor, revision])
  useEffect(() => {
    if (!baseline) { setBaselineEvents([]); return }
    let cancelled = false
    getJson<Event[]>('/api/runs/' + baseline.id + '/events')
      .then(next => { if (!cancelled) setBaselineEvents(next) })
    return () => { cancelled = true }
  }, [baseline?.id, revision])

  async function startRun() {
    setBusy(true)
    setError('')
    try {
      const result = await getJson<{ run_id: string }>('/demo/run', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ scenario })
      })
      await refreshRuns()
      setSelectedId(result.run_id)
      setCursor(0)
      setRevision(value => value + 1)
    } catch (cause) {
      setError(String(cause))
    } finally {
      setBusy(false)
    }
  }

  return <div className="workbench">
    <aside className="archive">
      <a className="wordmark" href="#top" aria-label="Chronos home"><span className="wordmark-orbit">◌</span>chronos<span className="wordmark-stop">.</span></a>
      <p className="archive-caption">A little observatory<br />for distributed systems.</p>
      <div className="archive-divider" />
      <div className="archive-heading"><span>The records</span><span>{String(runs.length).padStart(2, '0')}</span></div>
      <div className="run-list" aria-label="Recorded runs">{runs.map((run, index) => <button
        className={'run-item ' + (selectedId === run.id ? 'active' : '')}
        key={run.id}
        onClick={() => { setSelectedId(run.id); setCursor(0) }}
      ><span className="run-number">{String(index + 1).padStart(2, '0')}</span><span className="run-name">{run.scenario}<small>{short(run.id)} · {new Date(run.created_ms).toLocaleTimeString()}</small></span><span className={'run-pin ' + (run.scenario === 'normal' ? 'ok' : 'fault')} /></button>)}</div>
      <div className="archive-foot"><span className={'connection-light ' + (live ? 'online' : '')} />{live ? 'Recorder connected' : 'Recorder offline'}<small>Local demonstration environment</small></div>
    </aside>

    <main className="desk" id="top">
      <header className="desk-topline"><span>Chronos / field notes</span><span>local engine <i className={'connection-light ' + (live ? 'online' : '')} /></span></header>
      <div className="desk-body">
        <div className="opening">
          <div className="opening-copy"><span className="overline">case file {selectedRun ? short(selectedRun.id).toUpperCase() : '—'}</span><h1>Every event<br /><em>leaves a trace.</em></h1><p>Follow a request across services. Stop anywhere. See what the system knew at that moment.</p></div>
          <div className="opening-action"><span className="hand-note">make something happen ↘</span><label htmlFor="scenario">Run a controlled scenario</label><div className="run-controls"><select id="scenario" value={scenario} onChange={event => setScenario(event.target.value as typeof scenario)}>{scenarios.map(value => <option key={value} value={value}>{value}</option>)}</select><button onClick={startRun} disabled={busy}>{busy ? 'Recording…' : 'Record →'}</button></div><label className="mobile-record-label" htmlFor="record-select">Or open a record</label><select className="mobile-record-select" id="record-select" value={selectedId} onChange={event => { setSelectedId(event.target.value); setCursor(0) }}>{runs.map(run => <option key={run.id} value={run.id}>{run.scenario} / {short(run.id)}</option>)}</select></div>
        </div>
        {error ? <div className="error-banner" role="alert"><strong>Could not load the run.</strong><span>{error}</span><button onClick={() => setError('')} aria-label="Dismiss error">Close</button></div> : null}
        <div className="trace-rule"><span>trace / {selectedRun?.scenario || 'NO RUN'} <b>·</b> {selectedRun?.sealed ? 'sealed' : 'live'}</span><span>{events.length} events <b>·</b> {serviceCount} services <b>·</b> {edgeCount} causal links <b>·</b> {timeSpan}</span></div>

        <div className="work-area">
          <section className="ledger" aria-label="Event ledger"><div className="section-label"><span>A / event ledger</span><span>{events.length} entries</span></div><div className="ledger-title"><h2>What happened</h2><span className="hand-note">in recorded order</span></div><Timeline events={events} cursor={cursor} onSelect={setCursor} /></section>
          <section className="map-sheet" id="causal-graph"><div className="section-label"><span>B / causal map</span><span>Select a node</span></div><div className="map-title"><h2>Who caused what</h2><p>Messages cross the service lanes; lines follow recorded parents.</p></div><CausalGraph events={events} cursor={cursor} onSelect={setCursor} /><div className="map-caption"><span>Fig. 01 / execution graph</span><span>Lamport order within each service →</span></div></section>
          <div className="inspection">
            <section className="transport"><div className="section-label"><span>C / time machine</span><span>{String(cursor).padStart(2, '0')} / {String(events.length).padStart(2, '0')}</span></div><h2>Hold this moment.</h2><div className="cursor-display"><strong>{String(cursor).padStart(2, '0')}</strong><span>of {String(events.length).padStart(2, '0')} events</span></div><input aria-label="Replay position" type="range" min="0" max={events.length} value={cursor} onChange={event => setCursor(Number(event.target.value))} /><div className="replay-buttons"><button onClick={() => setCursor(0)} disabled={cursor === 0} aria-label="First event">|←</button><button onClick={() => setCursor(value => Math.max(0, value - 1))} disabled={cursor === 0} aria-label="Previous event">←</button><button onClick={() => setCursor(value => Math.min(events.length, value + 1))} disabled={cursor === events.length} aria-label="Next event">→</button><button onClick={() => setCursor(events.length)} disabled={cursor === events.length} aria-label="Last event">→|</button></div><p className="checkpoint-note">{view?.checkpoint_cursor ? 'Restored from checkpoint at step ' + view.checkpoint_cursor : 'Replayed from the beginning'}</p></section>
            <section className="state-sheet" id="state-inspector"><div className="section-label"><span>D / reconstructed state</span><span>{Object.keys(view?.state || {}).length} keys</span></div><h2>State at <em>{String(cursor).padStart(2, '0')}</em></h2><div className="state-list">{Object.entries(view?.state || {}).length ? Object.entries(view?.state || {}).map(([key, value]) => <div className="state-row" key={key}><span>{key}</span><code>{JSON.stringify(value)}</code></div>) : <div className="empty">No state yet.</div>}</div></section>
            <section className="event-sheet"><div className="section-label"><span>E / under the lens</span><span>{selectedEvent ? 'L' + selectedEvent.lamport : '—'}</span></div><h2>Selected event</h2>{selectedEvent ? <div className="detail-body"><div className="detail-title"><span className={'event-marker ' + eventTone(selectedEvent)} /><strong>{label(selectedEvent.kind)}</strong>{evidence.has(selectedEvent.id) ? <span className="evidence-tag">Evidence</span> : null}</div><dl><dt>Service</dt><dd>{selectedEvent.service}</dd><dt>Lamport</dt><dd>{selectedEvent.lamport}</dd><dt>Trace</dt><dd title={selectedEvent.trace_id}>{short(selectedEvent.trace_id)}</dd><dt>Parents</dt><dd>{selectedEvent.parents.length}</dd></dl><pre>{JSON.stringify({ detail: selectedEvent.detail, vector: selectedEvent.vector, effect: selectedEvent.effect, external: selectedEvent.external }, null, 2)}</pre></div> : <div className="empty">Choose an event to inspect its record.</div>}</section>
          </div>
        </div>

        <div className="below-workbench"><section className="topology-section"><div className="section-label"><span>F / service route</span><span>Through event {cursor}</span></div><h2>The route it took</h2><Topology events={activeEvents} /></section><section className="findings-section"><div className="section-label"><span>G / field observations</span><span>{findings.length} recorded</span></div><h2>Where it went wrong</h2><div className="findings-list">{findings.length ? findings.map((finding, index) => <button key={finding.root_event + '-' + index} className="finding" onClick={() => { const at = events.findIndex(event => event.id === finding.root_event); if (at >= 0) setCursor(at + 1) }}><span className="finding-index">{String(index + 1).padStart(2, '0')}</span><span><strong>{label(finding.kind)}</strong><small>{finding.summary}</small><em>{finding.evidence.length} evidence events · root {short(finding.root_event)}</em></span><span className="finding-arrow">↗</span></button>) : <div className="empty">No findings in this run.</div>}</div></section></div>
        <section className="comparison-section"><div className="section-label"><span>H / side by side</span><span>Normal ↔ current</span></div><div className="comparison-heading"><h2>Two versions of the story.</h2><p>Compare the recorded sequence with a normal run.</p></div><Comparison baseline={baseline} baselineEvents={baselineEvents} current={selectedRun} currentEvents={events} /><div className="legend"><span><i className="success" /> Success</span><span><i className="external" /> External</span><span><i className="danger" /> Failure</span></div></section>
        <footer><span>Chronos / a local trace archive</span><span>Replay applies recorded effects. External operations are not run again.</span></footer>
      </div>
    </main>
  </div>
}
