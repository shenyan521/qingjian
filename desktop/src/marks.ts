import {useEffect,useRef,useState} from 'react';
import {api,Marks,Mine,stamp} from './api';
const empty:Mine={v:2,uid:'',nick:'',revision:0,books:{},comments:[],replies:[],liked:[]};
const same=(a:any,b:any)=>JSON.stringify(a)===JSON.stringify(b);
export function mergeMine(base:Mine,local:Mine,remote:Mine):Mine{
 const out:Mine={...remote,books:{...remote.books},comments:[...remote.comments],replies:[...(remote.replies||[])],liked:[...remote.liked]};
 for(const key of new Set([...Object.keys(base.books),...Object.keys(local.books)]))if(!same(base.books[key],local.books[key])){if(local.books[key])out.books[key]=local.books[key];else delete out.books[key]}
 for(const [field,id] of [['comments','cid'],['replies','rid']] as const){
  const b=new Map((base[field]||[]).map(x=>[x[id],x])),l=new Map((local[field]||[]).map(x=>[x[id],x])),r=new Map((remote[field]||[]).map(x=>[x[id],x]));
  for(const k of new Set([...b.keys(),...l.keys()]))if(!same(b.get(k),l.get(k))){if(l.has(k))r.set(k,l.get(k));else r.delete(k)}
  out[field]=[...r.values()];
 }
 const likes=new Set(remote.liked);for(const x of base.liked)if(!local.liked.includes(x))likes.delete(x);for(const x of local.liked)if(!base.liked.includes(x))likes.add(x);out.liked=[...likes];
 if(local.nick!==base.nick)out.nick=local.nick;return out;
}
export function useMarks(onError:(s:string)=>void,ready:boolean){
 const [mine,setMine]=useState<Mine>(empty),[agg,setAgg]=useState<Marks['agg']>({books:{}}),[saveState,setSaveState]=useState('loading');
 const current=useRef(empty),base=useRef(empty),dirty=useRef(false),loaded=useRef(false),saving=useRef(false),timer=useRef<any>(null),generation=useRef(0),inFlight=useRef<Promise<void>|null>(null),cacheWarned=useRef(false);
 function cache(){try{localStorage.setItem('qingjian.pending',JSON.stringify({mine:current.current,base:base.current,dirty:dirty.current}));}catch{if(!cacheWarned.current){cacheWarned.current=true;onError('窗口缓存不可用，收藏和笔记将直接保存到本地记录文件。');}}}
 function flush():Promise<void>{
  if(inFlight.current)return inFlight.current;
  if(!loaded.current||!dirty.current)return Promise.resolve();saving.current=true;setSaveState('saving');
  const operation=(async()=>{try{
   while(dirty.current){
    const sent=structuredClone(current.current),version=generation.current;const result=await api<any>('/api/marks',{mine:sent});
    if(result.conflict){current.current=mergeMine(base.current,current.current,result.mine);base.current=result.mine;setMine({...current.current});cache();continue}
    if(!result.ok)throw new Error(result.msg||'个人记录保存失败');
    const remote=result.mine||{...sent,revision:result.revision};current.current=mergeMine(sent,current.current,remote);base.current=remote;dirty.current=version!==generation.current;setMine({...current.current});cache();
   }setSaveState('saved');
  }catch(e:any){setSaveState('error');onError(e.message)}finally{saving.current=false;inFlight.current=null}})();
  inFlight.current=operation;return operation;
 }
 useEffect(()=>{
  if(!ready)return;
  let pending:any;try{pending=JSON.parse(localStorage.getItem('qingjian.pending')||'null')}catch{}
  if(pending?.dirty){current.current={...empty,...pending.mine};base.current={...empty,...pending.base};dirty.current=true;setMine(current.current)}
  api<Marks>('/api/marks').then(d=>{setAgg(d.agg);current.current=dirty.current?mergeMine(base.current,current.current,d.mine):{...empty,...d.mine};base.current=d.mine;loaded.current=true;setMine({...current.current});cache();setSaveState('saved');if(d.warning)onError(d.warning);if(dirty.current)flush()}).catch(e=>{setSaveState('error');onError(e.message)});
  const unload=()=>cache();window.addEventListener('beforeunload',unload);return()=>{window.removeEventListener('beforeunload',unload);clearTimeout(timer.current)};
 },[ready]);
 function update(fn:(m:Mine)=>void){const next=structuredClone(current.current);fn(next);current.current=next;generation.current++;dirty.current=true;setMine(next);cache();clearTimeout(timer.current);timer.current=setTimeout(flush,250)}
 function like(bid:string,name:string){update(m=>{m.books[bid]={name,like:!m.books[bid]?.like,ts:stamp()}})}
 return {mine,agg,saveState,update,like,flush};
}
