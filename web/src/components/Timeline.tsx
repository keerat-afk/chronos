import { useEffect, useRef, useState } from 'react'
import { useRead } from '../api'
import type { SearchHit, WindowProps } from '../types'
import { displayTime, eventTone, label, pad } from '../types'
import { Icon } from './Icons'
import { PAGE } from '../trace'

type Props = WindowProps & { url: string; total: number }
export function Timeline({ url, events, cursor, onSelect, offset, total }: Props) {
  const [search, setSearch] = useState('')
  const [term, setTerm] = useState('')
  const ledger = useRef<HTMLDivElement>(null)
  useEffect(() => {
    const timer = window.setTimeout(() => setTerm(search.trim()), 180)
    return () => window.clearTimeout(timer)
  }, [search])
  const hits = useRead<SearchHit[]>(
    term ? url + '/search?q=' + encodeURIComponent(term) + '&limit=' + PAGE : '',
    total,
  )
  const rows = term ? hits.data : events.map((event, i) => ({ cursor: i + offset + 1, event }))
  useEffect(() => {
    const box = ledger.current
    const row = box?.querySelector<HTMLElement>('.selected')
    if (!row || !box) return
    const reveal = () => {
      if (
        row.offsetTop < box.scrollTop ||
        row.offsetTop + row.offsetHeight > box.scrollTop + box.clientHeight
      )
        box.scrollTop =
          row.offsetTop + row.offsetHeight <= box.clientHeight
            ? 0
            : row.offsetTop - box.clientHeight / 2 + row.offsetHeight / 2
    }
    reveal()
    const observer = new ResizeObserver(reveal)
    observer.observe(box)
    return () => observer.disconnect()
  }, [cursor, events, hits.data, term])
  return (
    <section className="ledger" aria-label="Event ledger">
      <div className="strip">
        <h2>Events</h2>
        <label className="search">
          <Icon name="search" />
          <input
            type="search"
            id="search"
            aria-label="Search events"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            placeholder="Service, ID, kind or key"
          />
          <kbd>/</kbd>
        </label>
      </div>
      <div ref={ledger} className="timeline-list">
        {rows?.map(({ event, cursor: at }) => (
          <button
            className={'timeline-event ' + (cursor === at ? 'selected' : '')}
            key={event.id}
            onClick={() => onSelect(at)}
            aria-pressed={cursor === at}
          >
            <small>{pad(at)}</small>
            <span className={'marker ' + eventTone(event)} />
            <span className="event-kind">
              <strong>{label(event.kind)}</strong>
              {event.effect && <code>{event.effect.key}</code>}
            </span>
            <span>{event.service}</span>
            <small>L{event.lamport}</small>
            <small className="event-time">{displayTime(event.time_ms)}</small>
          </button>
        ))}
        {!rows?.length && (
          <p className="empty">{hits.error || (!rows ? 'Searching…' : 'No matching events.')}</p>
        )}
      </div>
      <div className="pager">
        {term ? (
          <>
            <small>
              Up to {PAGE} hits · {rows?.length ?? 0} shown
            </small>
            <button onClick={() => setSearch('')}>Clear filter</button>
          </>
        ) : (
          <>
            <button disabled={!offset} onClick={() => onSelect(offset)}>
              ← Prev
            </button>
            <small>
              {offset + 1}–{offset + events.length} of {total}
            </small>
            <button disabled={offset + PAGE >= total} onClick={() => onSelect(offset + PAGE + 1)}>
              Next →
            </button>
          </>
        )}
      </div>
    </section>
  )
}
