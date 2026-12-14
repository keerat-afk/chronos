import { useEffect, useMemo, useRef, useState } from 'react'
import type { ReactNode } from 'react'
import { post, useRead } from '../api'
import type { Branch, Intervention, Run, Stats } from '../types'
import { displayTime, label, short } from '../types'
import { executionTree } from '../trace'
import { Icon } from './Icons'

type ArchiveProps = { runs: Run[]; branches: Branch[]; selected: string; open: (id: string) => void }
export function Archive({ runs, branches, selected, open }: ArchiveProps) {
  const tree = useMemo(() => executionTree(runs, branches), [runs, branches])
  const active = useRef<HTMLButtonElement>(null)
  useEffect(() => {
    const target = active.current
    if (!target?.parentElement) return
    const list = target.parentElement
    if (
      target.offsetTop < list.scrollTop ||
      target.offsetTop + target.offsetHeight > list.scrollTop + list.clientHeight
    )
      list.scrollTop = target.offsetTop
  }, [selected, tree])
  return (
    <aside className="archive">
      <div className="strip">
        <h2>Executions</h2>
        <small>{runs.length}</small>
      </div>
      <div className="run-list" aria-label="Recorded runs">
        {tree.map(({ run, branch, depth }) => (
          <button
            key={run.id}
            ref={run.id === selected ? active : null}
            className="run-item"
            onClick={() => open(run.id)}
            aria-pressed={selected === run.id}
            style={{ paddingLeft: 12 + Math.min(depth, 4) * 14 }}
            title={run.id + ' · ' + new Date(run.created_ms).toLocaleString()}
          >
            {branch ? <Icon name="fork" /> : <i className={run.sealed ? 'sealed' : ''} />}
            <span>
              <strong>{branch?.label || label(run.scenario)}</strong>
              <small>
                {short(run.id)} · {branch ? 'fork #' + branch.cursor : displayTime(run.created_ms)}
              </small>
            </span>
          </button>
        ))}
      </div>
      <div className="archive-foot">
        Recorded runs
        <br />
        <Icon name="fork" /> Simulated branches
      </div>
    </aside>
  )
}

export function Modal({ title, children, close }: { title: string; children: ReactNode; close: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null)
  useEffect(() => {
    const element = dialog.current!
    element.showModal()
    return () => element.close()
  }, [])
  return (
    <dialog ref={dialog} aria-label={title} onCancel={close}>
      <div className="strip">
        <h2>{title}</h2>
        <button className="icon" aria-label="Close" onClick={close}>
          <Icon name="close" />
        </button>
      </div>
      {children}
    </dialog>
  )
}

type ForkProps = {
  url: string
  cursor: number
  stats: Stats
  close: () => void
  created: (branch: Branch) => void
}
export function Fork({ url, cursor, stats, close, created }: ForkProps) {
  // checkout/1 reads the discount immediately after event four.
  const available = stats.cursors.filter((n) => n <= 4)
  const [at, setAt] = useState(() => available.filter((n) => n <= cursor).at(-1) ?? 0)
  const [kind, setKind] = useState('')
  const [value, setValue] = useState<string>()
  const [name, setName] = useState('')
  const [submitting, setSubmitting] = useState(false)
  const [error, setError] = useState('')
  const choices = useRead<Intervention[]>(url + '/interventions?cursor=' + at)
  const selected = choices.data?.find((item) => item.kind === kind) ?? choices.data?.[0]
  const argument = value ?? JSON.stringify(selected?.default_value) ?? ''
  async function submit() {
    if (!selected || submitting) return
    setSubmitting(true)
    setError('')
    try {
      const result = await post<Branch>(url + '/fork', {
        cursor: at,
        label: name.trim() || selected.label,
        intervention: { kind: selected.kind, value: JSON.parse(argument) },
      })
      created(result)
    } catch (e) {
      setError(String(e))
    } finally {
      setSubmitting(false)
    }
  }
  return (
    <Modal
      title="Fork execution"
      close={() => {
        if (!submitting) close()
      }}
    >
      <form
        className="fork-form"
        onSubmit={(e) => {
          e.preventDefault()
          void submit()
        }}
      >
        <p>
          Keep the recorded prefix and simulate the remaining checkout using a local model. No service or
          database calls are repeated.
        </p>
        <label>
          Checkpoint
          <select
            value={at}
            onChange={(e) => {
              setAt(Number(e.target.value))
              setValue(undefined)
              setKind('')
              setError('')
            }}
          >
            {available.map((n) => (
              <option key={n} value={n}>
                {n === 0 ? '#0 · before execution' : 'After event #' + n}
              </option>
            ))}
          </select>
        </label>
        {selected ? (
          <>
            <label>
              Intervention
              <select
                value={selected.kind}
                onChange={(e) => {
                  setKind(e.target.value)
                  setValue(undefined)
                  setError('')
                }}
              >
                {choices.data?.map((item) => (
                  <option key={item.kind} value={item.kind}>
                    {item.label}
                  </option>
                ))}
              </select>
            </label>
            <p>{selected.description}</p>
            <label>
              Value · JSON
              <input required value={argument} onChange={(e) => setValue(e.target.value)} />
            </label>
            <label>
              Branch name
              <input value={name} placeholder={selected.label} onChange={(e) => setName(e.target.value)} />
            </label>
          </>
        ) : (
          <p>
            {choices.error ||
              (choices.data
                ? 'No changes supported here. Select an earlier checkpoint.'
                : 'Checking interventions…')}
          </p>
        )}
        {!selected && at > 0 && (
          <button
            type="button"
            className="link"
            onClick={() => {
              setAt(0)
              setValue(undefined)
            }}
          >
            Use checkpoint #0
          </button>
        )}
        {error && <p role="alert">{error}</p>}
        <button className="primary" disabled={!selected || submitting}>
          <Icon name="fork" />
          {submitting ? 'Simulating…' : 'Run branch & compare'}
        </button>
      </form>
    </Modal>
  )
}
