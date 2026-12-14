const marks = {
  start: 'M5 5v14m14-13L9 12l10 6z',
  back: 'M7 5v14m11-13-8 6 8 6',
  play: 'M6 4v16l13-8Z',
  pause: 'M7 5v14M17 5v14',
  next: 'M17 5v14M6 6l8 6-8 6',
  end: 'M19 5v14M5 6l10 6-10 6z',
  fork: 'M6 20V4m0 11c6 0 12-3 12-11m-4 4 4-4 4 4',
  search: 'M17 10a7 7 0 1 1-14 0 7 7 0 1 1 14 0m-2 5 6 6',
  close: 'M6 6l12 12M6 18 18 6',
  key: 'M2 5h20v14H2ZM5 9h1m3 0h1m3 0h1m3 0h1M5 12h1m3 0h1m3 0h1m3 0h1M8 15h8',
}
export function Icon({ name }: { name: keyof typeof marks }) {
  return (
    <svg
      width="17"
      height="17"
      viewBox="0 0 24 24"
      stroke="currentColor"
      strokeWidth={name === 'pause' ? 4 : 1.8}
      strokeLinejoin="round"
      fill={name === 'play' ? 'currentColor' : 'none'}
      aria-hidden="true"
    >
      <path d={marks[name]} />
    </svg>
  )
}
export function Wordmark() {
  return (
    <div className="brand">
      <svg
        width="31"
        height="31"
        aria-hidden="true"
        viewBox="0 0 36 36"
        fill="none"
        stroke="currentColor"
        strokeWidth="2"
      >
        <path d="M31 10a15 15 0 1 0 0 16 M26.5 12.5a10 10 0 1 0 0 11 M22 15a5 5 0 1 0 0 6" />
        <path d="M18 18h15" stroke="var(--rust)" strokeWidth="3" />
      </svg>
      <b>Chronos</b>
      <span>Studio</span>
    </div>
  )
}
