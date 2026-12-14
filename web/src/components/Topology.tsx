import type { Event } from '../types'
import { eventTone } from '../types'
import { serviceLinks } from '../trace'

export function Topology({ events }: { events: Event[] }) {
  const links = serviceLinks(events)
  return (
    <div className="routes">
      <p>Cross-service parent links through the playhead in this window</p>
      {links.map(({ from, to, count }) => (
        <div key={JSON.stringify([from, to])} className="route">
          <b>{from}</b>
          <span>
            {count} {count === 1 ? 'link' : 'links'}
          </span>
          <b>{to}</b>
        </div>
      ))}
      {!links.length && <small>No recorded calls across services here.</small>}
      <div className="service-counts">
        {Array.from(new Set(events.map((e) => e.service)), (service) => {
          const serviceEvents = events.filter((e) => e.service === service)
          const failures = serviceEvents.filter((e) => eventTone(e) === 'danger').length
          return (
            <span key={service}>
              {service} · {serviceEvents.length} {serviceEvents.length === 1 ? 'event' : 'events'}
              {failures > 0 && (
                <b>
                  {' '}
                  · {failures} fault {failures === 1 ? 'signal' : 'signals'}
                </b>
              )}
            </span>
          )
        })}
      </div>
    </div>
  )
}
