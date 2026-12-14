import { useEffect, useRef, useState } from 'react'
import { post } from '../api'

const examples = [
  'FIRST CHANGE "gateway/discount_cents"',
  'BEFORE CALL "quote"',
  'PRECEDING EXCEPTION',
  'BEFORE 8',
  'INFLUENCES 8',
  'STATE AT 4',
  'DIFF 4 8',
  'BRANCHES',
]
export function Query({ url }: { url: string }) {
  const [query, setQuery] = useState(examples[0])
  const [answer, setAnswer] = useState<{ query: string; ms: number; text: string; error: boolean }>()
  const [busy, setBusy] = useState(false)
  const job = useRef<AbortController | null>(null)
  useEffect(() => () => job.current?.abort(), [])
  async function run() {
    if (!query.trim() || busy) return
    const controller = (job.current = new AbortController())
    setBusy(true)
    const start = performance.now()
    try {
      const { result } = await post<{ result: unknown }>(url + '/query', { query }, controller.signal)
      setAnswer({ query, ms: performance.now() - start, text: JSON.stringify(result, null, 2), error: false })
    } catch (e) {
      if (!controller.signal.aborted)
        setAnswer({ query, ms: performance.now() - start, text: String(e), error: true })
    } finally {
      setBusy(false)
    }
  }
  return (
    <section className="query">
      <h2>Chronos Query Language</h2>
      <p>Query this execution. Try an example or edit a statement.</p>
      <div className="examples">
        {examples.map((item) => (
          <button key={item} onClick={() => setQuery(item)}>
            {item}
          </button>
        ))}
      </div>
      <textarea
        aria-label="Temporal query"
        spellCheck="false"
        value={query}
        onChange={(e) => setQuery(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) void run()
        }}
      />
      <div className="line">
        <button className="primary" disabled={!query.trim() || busy} onClick={run}>
          {busy ? 'Running…' : 'Run query'}
        </button>
        <small>⌘ / Ctrl + Enter</small>
      </div>
      {answer && (
        <>
          <h3>
            {answer.query} · {answer.ms.toFixed(1)} ms round trip
          </h3>
          <pre role={answer.error ? 'alert' : 'status'}>{answer.text}</pre>
        </>
      )}
    </section>
  )
}
