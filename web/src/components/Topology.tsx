import type {Event} from '../types'
export function Topology({events}:{events:Event[]}) {
  const counts=Object.fromEntries(['gateway','inventory','payment'].map(name=>[name,events.filter(e=>e.service===name).length]))
  const failed=new Set(events.filter(e=>/failure|timeout|dropped|network_delay/.test(e.kind)).map(e=>e.service))
  for(const event of events){
    if(event.kind==='timeout'&&typeof event.detail.service==='string')failed.add(event.detail.service)
    if(event.kind==='message_dropped'&&typeof event.detail.to==='string')failed.add(event.detail.to)
  }
  return <div className="topology"><div className="topology-service"><span className="service-icon gateway">G</span><strong>Gateway</strong><small>{counts.gateway} events</small><span className={`service-status ${failed.has('gateway')?'bad':'good'}`}>{failed.has('gateway')?'Degraded':'Healthy'}</span></div>
    <div className="topology-connect"><span>↗</span><span>↘</span></div><div className="topology-targets">{(['inventory','payment'] as const).map(name=><div className="topology-service" key={name}><span className={`service-icon ${name}`}>{name[0].toUpperCase()}</span><strong>{name[0].toUpperCase()+name.slice(1)}</strong><small>{counts[name]} events</small><span className={`service-status ${failed.has(name)?'bad':'good'}`}>{failed.has(name)?'Affected':counts[name]?'Healthy':'No events'}</span></div>)}</div>
  </div>
}
