import type {Event} from '../types'
import {eventTone,label,short} from '../types'

const services=['gateway','inventory','payment']
export function CausalGraph({events,cursor,onSelect}:{events:Event[],cursor:number,onSelect:(n:number)=>void}) {
  const shown=events.slice(0,80)
  const positions=new Map(shown.map((event,index)=>[event.id,{x:82+services.indexOf(event.service)*202,y:46+index*38}]))
  return <div className="graph-scroll"><svg className="graph" width="610" height={Math.max(170,shown.length*38+48)} role="img" aria-label="Causal event graph">
    {services.map((name,i)=><g key={name}><text x={82+i*202} y={20} textAnchor="middle" className="graph-heading">{name}</text><line x1={82+i*202} x2={82+i*202} y1="30" y2={Math.max(150,shown.length*38+25)} className="graph-lane"/></g>)}
    {shown.flatMap(event=>event.parents.filter(parent=>positions.has(parent)).map(parent=>{const from=positions.get(parent)!;const to=positions.get(event.id)!;return <path key={`${parent}-${event.id}`} d={`M${from.x},${from.y} C${from.x},${from.y+18} ${to.x},${to.y-18} ${to.x},${to.y}`} className="graph-edge"/>}))}
    {shown.map((event,index)=>{const point=positions.get(event.id)!;const tone=eventTone(event);return <g key={event.id} className="graph-node" onClick={()=>onSelect(index+1)} tabIndex={0} role="button" aria-label={`Select ${label(event.kind)} event ${short(event.id)}`} onKeyDown={e=>{if(e.key==='Enter')onSelect(index+1)}}>
      <circle cx={point.x} cy={point.y} r={cursor===index+1?12:9} className={`node-${tone} ${cursor===index+1?'active':''}`}/><title>{`${event.service}: ${label(event.kind)} · L${event.lamport}`}</title>
      <text x={point.x+17} y={point.y+4} className="graph-label">{label(event.kind)}</text>
    </g>})}
  </svg>{events.length>80?<div className="graph-note">Showing first 80 of {events.length} events. Timeline contains the complete run.</div>:null}</div>
}
