import { useEffect, useRef, useState } from 'react'
import type { WindowProps } from '../types'
import { eventTone, label, pad } from '../types'
import { framesFor } from '../trace'
import { Topology } from './Topology'

function Chart({ events, cursor, offset, onSelect, flame }: WindowProps & { flame: boolean }) {
  const services = [...new Set(events.map((e) => e.service))]
  const frames = flame ? framesFor(events) : []
  const rows = flame
    ? Array.from({ length: Math.max(0, ...frames.map((f) => f.lane + 1)) }, (_, i) => 'Stack ' + (i + 1))
    : services
  const canvas = useRef<HTMLDivElement>(null)
  const [hover, setHover] = useState<number>()
  const index = cursor - 1 - offset
  const preview = events[hover ?? index]
  const height = Math.max(rows.length * 36, 146)
  const spacing = height / Math.max(1, rows.length)
  const x = (i: number) => ((i + 0.5) / events.length) * 100 + '%'
  const y = (i: number) => spacing * (i + 0.5)
  const points = events.map((event, i) => ({ x: i + 0.5, y: y(services.indexOf(event.service)) }))
  const byId = new Map(events.map((event, i) => [event.id, i]))
  const faults = events.filter((event) => eventTone(event) === 'danger').length
  useEffect(() => {
    const view = canvas.current
    if (!view) return
    function reveal() {
      if (!view) return
      const selected =
        view.querySelector<HTMLElement>('.current') ?? view.querySelector<HTMLElement>('.playhead')
      if (!selected) {
        view.scrollLeft = 0
        return
      }
      const visible = view.getBoundingClientRect()
      const target = selected.getBoundingClientRect()
      if (target.right > visible.right || target.left < visible.left + 116)
        view.scrollLeft += target.left - visible.left - visible.width / 2 - 58
      if (target.bottom > visible.bottom || target.top < visible.top)
        view.scrollTop += target.top - visible.top - visible.height / 2
    }
    reveal()
    const observer = new ResizeObserver(reveal)
    observer.observe(view)
    return () => observer.disconnect()
  }, [index, offset, flame, events])
  if (!events.length) return <p className="empty">Waiting for events…</p>
  if (flame && !frames.length)
    return (
      <p className="empty">
        No function calls with matching returns in this window. Inspect individual events in the ledger.
      </p>
    )
  return (
    <>
      <div className="plot-scroll" ref={canvas} onMouseLeave={() => setHover(undefined)}>
        <div className="plot" style={{ minWidth: 116 + events.length * 27 }}>
          <div className="lane-labels">
            <small>EVENT #</small>
            {rows.map((row, i) => (
              <div key={row} style={{ height: spacing }} title={row}>
                <i className={'ink' + (i % 5)} />
                {row}
              </div>
            ))}
          </div>
          <div className="tracks">
            <div className="ruler">
              {events.map((e, i) => (
                <span key={e.id} style={{ left: x(i) }}>
                  {i === 0 || (i + 1) % 5 === 0 || i + 1 === events.length ? pad(i + 1 + offset) : ''}
                </span>
              ))}
            </div>
            <div className="lanes" style={{ height }}>
              {rows.map((row, i) => (
                <div className="lane" key={row} style={{ height: spacing }}>
                  <hr />
                </div>
              ))}
              {events.map((e, i) => (
                <i key={e.id} className="tick" style={{ left: x(i) }} />
              ))}
              {index >= 0 && <div className="playhead" style={{ left: x(index) }} />}
              {flame ? (
                frames.map((f) => (
                  <button
                    key={f.start}
                    className={
                      'frame ink' + (f.lane % 5) + (index >= f.start && index <= f.end ? ' current' : '')
                    }
                    style={{
                      top: y(f.lane) - 15,
                      left: (f.start / events.length) * 100 + '%',
                      width: ((f.end - f.start + 1) / events.length) * 100 + '%',
                    }}
                    onClick={() => onSelect(offset + f.start + 1)}
                    onMouseEnter={() => setHover(f.start)}
                    title={
                      f.service +
                      ' / ' +
                      f.name +
                      ' · #' +
                      (offset + 1 + f.start) +
                      '–' +
                      (offset + 1 + f.end)
                    }
                  >
                    {f.name} · {f.service}
                  </button>
                ))
              ) : (
                <>
                  <svg
                    className="edges"
                    viewBox={'0 0 ' + events.length + ' ' + height}
                    preserveAspectRatio="none"
                    aria-hidden="true"
                  >
                    {events.flatMap((e, i) =>
                      e.parents.map((id) => {
                        const p = byId.get(id)
                        if (p === undefined) return null
                        const from = points[p],
                          to = points[i],
                          mid = (from.x + to.x) / 2
                        const bend = from.y === to.y && i - p > 1 ? -spacing * 0.55 : 0
                        return (
                          <path
                            key={id + '-' + e.id}
                            className={index === p || index === i ? 'traced' : ''}
                            d={`M ${from.x} ${from.y} C ${mid} ${from.y + bend} ${mid} ${to.y + bend} ${to.x} ${to.y}`}
                          />
                        )
                      }),
                    )}
                  </svg>
                  {events.map((event, i) => (
                    <button
                      key={event.id}
                      className={
                        'node ' +
                        eventTone(event) +
                        ' ink' +
                        (services.indexOf(event.service) % 5) +
                        (i === index ? ' current' : '') +
                        (i > index ? ' future' : '')
                      }
                      style={{ left: x(i), top: points[i].y }}
                      aria-label={'Select ' + label(event.kind) + ' event ' + (offset + i + 1)}
                      title={'#' + (offset + i + 1) + ' ' + event.service + ' / ' + label(event.kind)}
                      onMouseEnter={() => setHover(i)}
                      onClick={() => {
                        setHover(undefined)
                        onSelect(offset + i + 1)
                      }}
                    >
                      <i />
                    </button>
                  ))}
                </>
              )}
            </div>
          </div>
        </div>
      </div>
      <div className="plot-caption">
        <span>
          {preview
            ? '#' +
              pad(offset + 1 + (hover ?? index)) +
              ' · ' +
              preview.service +
              ' / ' +
              label(preview.kind) +
              ' · L' +
              preview.lamport
            : 'Before first event'}
        </span>
        {flame ? (
          <span>Width in events · paired calls only</span>
        ) : (
          <span>
            {faults > 0 ? (
              <b>
                {faults} fault {faults === 1 ? 'signal' : 'signals'} ·{' '}
              </b>
            ) : null}
            Parents → children
          </span>
        )}
      </div>
    </>
  )
}
export function CausalGraph(props: WindowProps) {
  const [mode, setMode] = useState('Service timeline')
  return (
    <section id="causal-graph">
      <div className="strip">
        <nav>
          {['Service timeline', 'Flame graph', 'Topology'].map((name) => (
            <button key={name} aria-pressed={name === mode} onClick={() => setMode(name)}>
              {name}
            </button>
          ))}
        </nav>
        <small>
          #{props.offset + 1}–{props.offset + props.events.length}
        </small>
      </div>
      {mode === 'Topology' ? (
        <Topology events={props.events.slice(0, props.cursor - props.offset)} />
      ) : (
        <Chart {...props} flame={mode === 'Flame graph'} />
      )}
    </section>
  )
}
