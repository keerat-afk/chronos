// Default runs record a synthetic checkout. --existing benchmarks a sealed synthetic counter log.
import assert from 'node:assert/strict'
import { fileURLToPath } from 'node:url'
import { chromium } from 'playwright-core'
import { platform, arch } from 'node:os'

const url = new URL(process.env.STUDIO_URL || 'http://127.0.0.1:5173')
assert.ok(['127.0.0.1', 'localhost', '[::1]'].includes(url.hostname), 'Use a loopback Studio URL')
const executablePath = process.env.CHROME_BIN
const browser = await chromium.launch(executablePath ? { executablePath } : { channel: 'chrome' })
const existing = process.argv.includes('--existing')
assert.ok(!existing || process.argv.includes('--bench'), '--existing requires --bench')
const errors = []
let pageRequests = 0
const page = await browser.newPage({ viewport: { width: 1440, height: 900 } })
const button = (name) => page.getByRole('button', { name, exact: true })
async function screenshot(view) {
  if (!process.argv.includes('--screenshots')) return
  await page.evaluate(() => document.fonts.ready)
  await page.mouse.move(0, 0)
  const path = fileURLToPath(new URL('../../docs/images/studio-' + view + '.png', import.meta.url))
  await page.screenshot({ path })
}
page.on('pageerror', (err) => errors.push(String(err)))
page.on('response', (response) => {
  const target = new URL(response.url())
  if (target.pathname.endsWith('/events')) {
    pageRequests++
    const limit = Number(target.searchParams.get('limit'))
    if (existing && !(limit > 0 && limit <= 96)) errors.push('Unbounded event page')
  }
  if (response.status() >= 400) errors.push(response.status() + ' ' + response.url())
})
page.setDefaultTimeout(10_000)

async function record() {
  await page.goto(url.href)
  await page.locator('#scenario').selectOption('wrong_total')
  const completed = page.waitForResponse((response) => response.url().endsWith('/demo/run'))
  await button('Record').click()
  const response = await completed
  if (!response.ok()) throw Error(await response.text())
  const { run_id } = await response.json()
  await page.locator('.run-head').getByText(run_id.slice(0, 8), { exact: false }).waitFor()
  await page.locator('.timeline-event.selected').waitFor()
  await page.locator('.inspection .state-row').first().waitFor()
  return run_id
}

async function benchmark() {
  const count = Number(await page.locator('.scrub input').getAttribute('max'))
  if (existing) {
    assert.ok(count > 96)
    assert.ok((await page.locator('.timeline-event').count()) <= 96)
    assert.ok((await page.locator('.inspection').innerText()).includes(String(count - 1)))
  }
  const initialRequests = pageRequests
  assert.ok(count > 5)
  // Wait for the UI's measure after each key. Synthetic CPU loops and network idling
  // would measure unrelated work. Discard two warm-up seeks.
  const samples = await page.evaluate(async () => {
    const seek = (key) =>
      new Promise((resolve, reject) => {
        const timer = setTimeout(() => reject(Error('no seek measurement')), 5000)
        const listener = new PerformanceObserver((list) => {
          const result = list.getEntriesByName('chronos.seek')[0]
          if (result) {
            clearTimeout(timer)
            listener.disconnect()
            resolve(result.duration)
          }
        })
        listener.observe({ entryTypes: ['measure'] })
        window.dispatchEvent(new KeyboardEvent('keydown', { key }))
      })
    const times = []
    for (let i = 0; i < 22; i++) times.push(await seek(i % 2 ? 'End' : 'Home'))
    return times.slice(2)
  })
  if (existing) assert.ok(pageRequests - initialRequests >= 22, 'each seek must load a different page')
  samples.sort((a, b) => a - b)
  const percentile = (q) => +samples[Math.ceil(samples.length * q) - 1].toFixed(2)
  console.log(
    JSON.stringify({
      workload: (existing ? 'synthetic counter' : 'wrong_total') + ' · alternating Home and End',
      event_pages: pageRequests - initialRequests,
      events: count,
      samples: samples.length,
      metric: 'chronos.seek',
      browser: browser.version(),
      platform: platform(),
      arch: arch(),
      p50_ms: percentile(0.5),
      p95_ms: percentile(0.95),
      max_ms: percentile(1),
    }),
  )
}

async function smoke() {
  await page.setViewportSize({ width: 1440, height: 1024 })
  await page.waitForFunction(() => {
    const selected = document.querySelector('.timeline-event.selected')?.getBoundingClientRect()
    const viewport = document.querySelector('.timeline-list')?.getBoundingClientRect()
    return selected && viewport && selected.bottom <= viewport.bottom + 1
  })
  await button('First event').click()
  await page.getByText('No state at this position.').waitFor()
  await button('Play').click()
  await page.locator('.timeline-event.selected').waitFor()
  await button('Pause').click()
  await button('Flame graph').click()
  await page.locator('.frame').filter({ hasText: 'quote' }).first().click()
  await button('Service timeline').click()
  await page.locator('.node').nth(4).click()
  await page.locator('.state-row.highlight').filter({ hasText: 'gateway/discount_cents' }).waitFor()
  await button('Source').click()
  await page.locator('.source pre .highlight').waitFor()
  await button('Evidence').click()
  await page.getByText(/Confidence ·/).waitFor()
  await screenshot('timeline')
  await page.getByRole('searchbox', { name: 'Search events' }).fill('discount_cents')
  await button('Clear filter').click()
  await button('Storage').click()
  await button('Verify replay').click()
  await page.locator('pre').filter({ hasText: '"verified": true' }).waitFor()
  await button('CQL').click()
  await button('Run query').click()
  await page.locator('.query pre[role=status]').waitFor()
  await button('Fork').click()
  await page.getByLabel('Checkpoint').selectOption('4')
  await page.getByLabel('Value · JSON').fill('500')
  await page.getByLabel('Branch name').fill('Restore discount')
  await button('Run branch & compare').click()
  const row = page.locator('.comparison tr.highlight').filter({ hasText: 'gateway/total_cents' })
  await row.waitFor()
  assert.deepEqual(await row.locator('td').allTextContents(), ['gateway/total_cents', '5000', '4500'])
  await page.locator('.witness code').filter({hasText:'discount_cents = 500'}).waitFor()
  await screenshot('compare')
  await button('Timeline').click()
  await page.locator('.timeline-event.selected').waitFor()
  for (const width of [1440, 1024, 768, 390]) {
    await page.setViewportSize({ width, height: 850 })
    assert.ok(
      await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth),
      'viewport overflow at ' + width,
    )
  }
  console.log('Studio smoke passed')
}

try {
  if (existing) {
    await page.goto(url.href)
    await page.locator('.run-head h1').filter({ hasText: /^synthetic$/i }).waitFor()
    await page.locator('.timeline-event.selected').waitFor()
    await page.locator('.inspection .state-row').first().waitFor()
  } else await record()
  if (process.argv.includes('--bench')) await benchmark()
  else await smoke()
  assert.deepEqual(errors, [])
} catch (error) {
  console.error(errors, await page.locator('[role=alert]').allTextContents())
  throw error
} finally {
  await browser.close()
}
