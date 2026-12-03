import {api,readingMode} from './api';

type Pending={bid:string;progress:Record<string,any>};
const key='qingjian.progress.pending';
const pending=new Map<string,Pending>();
const queued=new Map<string,number>();
let clock=Date.now(),queue:Promise<unknown>=Promise.resolve();
try{
 for(const entry of JSON.parse(readingMode?'[]':localStorage.getItem(key)||'[]')){
  if(typeof entry?.bid==='string'&&entry.progress&&typeof entry.progress==='object'){
   pending.set(entry.bid,entry);clock=Math.max(clock,Number(entry.progress._client_revision)||0);
  }
 }
}catch{}
function cache(){if(readingMode)return;try{localStorage.setItem(key,JSON.stringify([...pending.values()]));}catch{}}
function acknowledge(entry:Pending){
 if(pending.get(entry.bid)?.progress._client_revision===entry.progress._client_revision)pending.delete(entry.bid);
 cache();
}
function enqueue(entry:Pending){
 const revision=entry.progress._client_revision;
 if(queued.get(entry.bid)===revision)return queue;
 queued.set(entry.bid,revision);
 const operation=queue.catch(()=>{}).then(()=>api('/api/progress',entry));
 queue=operation;
 operation.then(()=>acknowledge(entry),()=>{}).finally(()=>{if(queued.get(entry.bid)===revision)queued.delete(entry.bid);});
 return operation;
}
export function saveReadingProgress(bid:string,progress:Record<string,any>,keepalive=false):Promise<unknown>{
 clock=Math.max(Date.now(),clock+1);
 const entry={bid,progress:{...structuredClone(progress),_client_revision:clock}};
 pending.set(bid,entry);cache();
 if(keepalive)return api('/api/progress',entry,undefined,true).then(result=>{acknowledge(entry);return result;});
 return enqueue(entry);
}
export async function flushReadingProgress(bid?:string):Promise<void>{
 await Promise.all([...pending.values()].filter(entry=>!bid||entry.bid===bid).map(enqueue));
}
export function readingProgress(bid:string,remote:Record<string,any>={}){
 clock=Math.max(clock,Number(remote?._client_revision)||0);
 const local=pending.get(bid)?.progress;
 return local&&Number(local._client_revision)>=Number(remote?._client_revision||0)?local:remote;
}
