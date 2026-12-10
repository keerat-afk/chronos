import type {Event,Run} from '../types'
import {eventTone,label} from '../types'
export function Comparison({baseline,baselineEvents,current,currentEvents}:{baseline:Run|undefined,baselineEvents:Event[],current:Run|undefined,currentEvents:Event[]}) {
  if(!current||!baseline||current.id===baseline.id)return <div className="empty comparison-empty">Run a normal scenario and a fault scenario to compare their recorded timelines.</div>
  const render=(events:Event[])=><div className="compare-track">{events.map((event,index)=><span key={event.id} className={`compare-dot ${eventTone(event)}`} title={`${index+1}. ${event.service}: ${label(event.kind)}`}/>)}</div>
  return <div className="comparison"><div><span className="compare-label">Normal baseline</span>{render(baselineEvents)}<small>{baselineEvents.length} events</small></div><div><span className="compare-label">Current · {current.scenario}</span>{render(currentEvents)}<small>{currentEvents.length} events</small></div></div>
}
