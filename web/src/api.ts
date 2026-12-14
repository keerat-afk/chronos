import { useCallback, useEffect, useState } from 'react'

export async function request<T>(url: string, options?: RequestInit): Promise<T> {
  const response = await fetch(url, options)
  if (!response.ok) {
    const message = await response.text()
    let error: string
    try {
      error = JSON.parse(message).error
    } catch {
      error = message
    }
    throw new Error(error || response.statusText)
  }
  return response.json()
}

export function post<T>(url: string, body: unknown, signal?: AbortSignal) {
  return request<T>(url, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
    signal,
  })
}

type Result<T> = { url: string; data?: T; error?: string }

// Mask data from the previous URL synchronously, even before effect cleanup.
// A repeated read of the same resource (e.g. a live append) can reuse its last value.
export function useRead<T>(url: string, revision = 0): Result<T> {
  const [result, setResult] = useState<Result<T>>({ url: '' })
  useEffect(() => {
    if (!url) return
    const controller = new AbortController()
    request<T>(url, { signal: controller.signal })
      .then((data) => {
        if (!controller.signal.aborted) setResult({ url, data })
      })
      .catch((err) => {
        if (!controller.signal.aborted) setResult({ url, error: String(err) })
      })
    return () => controller.abort()
  }, [url, revision])
  return url && result.url === url ? result : { url }
}

// Coalesce bursts. The server is the authority on causal order, including resync.
export function useRecorder() {
  const [live, setLive] = useState(false)
  const [revision, setRevision] = useState(0)
  const refresh = useCallback(() => setRevision((value) => value + 1), [])
  useEffect(() => {
    let stopped = false,
      socket: WebSocket,
      retry: number,
      timer: number | undefined
    function invalidate() {
      if (!timer)
        timer = window.setTimeout(() => {
          timer = undefined
          refresh()
        }, 250)
    }
    function connect() {
      socket = new WebSocket(
        (location.protocol === 'https:' ? 'wss://' : 'ws://') + location.host + '/api/ws',
      )
      socket.onopen = () => {
        if (!stopped) {
          setLive(true)
          invalidate()
        }
      }
      socket.onmessage = invalidate
      socket.onclose = () => {
        if (stopped) return
        setLive(false)
        retry = window.setTimeout(connect, 2000)
      }
    }
    connect()
    return () => {
      stopped = true
      window.clearTimeout(retry)
      window.clearTimeout(timer)
      socket.close()
    }
  }, [refresh])
  return { live, revision, refresh }
}
