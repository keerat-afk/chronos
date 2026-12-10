export type Effect = {op:'set',key:string,value:unknown}|{op:'delete',key:string}
export type Event = {id:string,run_id:string,service:string,kind:string,lamport:number,vector:Record<string,number>,parents:string[],trace_id:string,span_id:string,time_ms:number,detail:Record<string,unknown>,effect:Effect|null,external:boolean}
export type Run = {id:string,scenario:string,created_ms:number,sealed:boolean}
export type Finding = {kind:string,summary:string,root_event:string,evidence:string[]}
export type ReplayView = {cursor:number,total:number,state:Record<string,unknown>,ordered_ids:string[],checkpoint_cursor:number}
export const scenarios = ['normal','latency','outage','drop','database','race','inconsistent'] as const
export const short = (id:string) => id.slice(0,8)
export const label = (kind:string) => kind.replaceAll('_',' ')
export const eventTone = (event:Event) => /failure|timeout|dropped/.test(event.kind) ? 'danger' : /completed|authorized|reserved/.test(event.kind) ? 'success' : event.external ? 'external' : 'normal'
