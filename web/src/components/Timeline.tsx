import type {Event} from '../types'
import {eventTone,label,short} from '../types'
export function Timeline({events,cursor,onSelect}:{events:Event[],cursor:number,onSelect:(n:number)=>void}) {
  return <div className="timeline-list">{events.length===0?<div className="empty">No events recorded yet.</div>:events.map((event,index)=><button className={`timeline-event ${cursor===index+1?'selected':''}`} key={event.id} onClick={()=>onSelect(index+1)}>
    <span className={`event-marker ${eventTone(event)}`}/><span className="event-index">{String(index+1).padStart(2,'0')}</span>
    <span className="event-main"><strong>{label(event.kind)}</strong><small>{event.service} · {short(event.id)}</small></span>
    <span className="event-meta"><span>L{event.lamport}</span><small>{new Date(event.time_ms).toLocaleTimeString()}</small></span>
  </button>)}</div>
}
