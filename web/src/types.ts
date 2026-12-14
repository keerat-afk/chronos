export type Effect = { op: 'set'; key: string; value: unknown } | { op: 'delete'; key: string }
export type Event = {
  id: string
  run_id: string
  service: string
  kind: string
  lamport: number
  vector: Record<string, number>
  parents: string[]
  trace_id: string
  span_id: string
  time_ms: number
  detail: unknown
  effect: Effect | null
  external: boolean
}
export type Run = { id: string; scenario: string; created_ms: number; sealed: boolean }
export type Finding = { kind: string; summary: string; root_event: string; evidence: string[] }
export type ReplayView = {
  cursor: number
  total: number
  state: Record<string, unknown>
  checkpoint_cursor: number
}
export const scenarios = [
  'normal',
  'duplicate',
  'wrong_total',
  'race',
  'inconsistent',
  'delayed_message',
  'job_failure',
  'latency',
  'outage',
  'drop',
  'database',
] as const
export const short = (id: string) => id.slice(0, 8)
export const label = (kind: string) => kind.replaceAll('_', ' ')
export const eventTone = (event: Event) =>
  /failure|timeout|dropped|failed|exception|rejected/.test(event.kind)
    ? 'danger'
    : /completed|authorized|reserved|succeeded/.test(event.kind)
      ? 'success'
      : event.external
        ? 'external'
        : 'normal'
export const pad = (n: number) => String(n).padStart(2, '0')
export const displayTime = (ms: number) => new Date(ms).toTimeString().slice(0, 8)
export const detailOf = (event: Event): Record<string, unknown> =>
  typeof event.detail === 'object' && event.detail ? (event.detail as Record<string, unknown>) : {}
export type WindowProps = { events: Event[]; offset: number; cursor: number; onSelect: (n: number) => void }
export type Stats = {
  events: number
  raw_bytes: number
  compressed_bytes: number
  checkpoints: number
  cursors: number[]
  cursors_truncated: boolean
  forkable: boolean
  lab_enabled: boolean
  sealed: boolean
}
export type Intervention = { kind: string; label: string; description: string; default_value: unknown }
export type Decision = { kind: string; value: unknown }
export type Branch = {
  id: string
  parent_id: string
  root_id: string
  cursor: number
  label: string
  intervention: Decision
  model?: string
  model_sha256?: string
  control_path?: number[]
  branch_path?: number[]
  minimum?: { minimum_size: number; trials: number; sets: Decision[][] }
}
export type Explanation = {
  evidence: string[]
  confidence: string
  alternatives: string[]
  summary: string
  edges: { from: string; to: string; kind: string }[]
}
export type ComparisonData = {
  left: Record<string, unknown>
  right: Record<string, unknown>
  changes: { key: string; before: unknown; after: unknown; before_present: boolean; after_present: boolean }[]
  first_divergence: number | null
  explanation: string
}
export type SearchHit = { cursor: number; event: Event }
