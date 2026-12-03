export type WarningTag={id:string;label:string;severity:string};
export type TopicTag={id:string;label:string;category:string};
export type TopicPreset={id:string;category:string;label:string;keywords:string[]};
export type TopicCatalog={categories:{id:string;label:string}[];presets:TopicPreset[]};
export type Book={bid:string;name:string;no:number;cls:string;cls_name:string;h:number;h_label:string;method:string;person:string;length:string;status:string;nchar:number;nchunks:number;intro:string;review:string;tags:string[];xps:string[];formats?:string[];available?:boolean;files?:string[];related?:any[];desktop_files?:BookFile[];progress?:any;warnings?:WarningTag[];topics?:TopicTag[]};
export type BookFile={id:number;rel:string;bid:string;size:number;format:string;present:number;state:string;error:string};
export type Hit={text:string;seq:number;hl:string[];reality?:string;reality_label?:string;chapter?:string|null};
export type Result={book:Book;score:number;hits:Hit[];folded?:boolean};
export type SemanticStatus={available:boolean;loaded:boolean;indexed_books:number;indexed_samples:number;local_embedded_books:number;disk_bytes:number;model_name:string;idle_unload_secs:number};
export type SearchMeta={filter_banter:boolean;proximity:'scene'|'book';window_chars:number;ordered:boolean;positive_terms:string[];excluded_terms?:string[];strict_excluded_terms?:string[];sort?:string;topic?:string};
export type Found={results:Result[];total:number;page:number;size:number;semantic_used?:boolean;semantic_pending?:boolean;semantic_error?:string;search_pending?:boolean;search_error?:string;indexing?:boolean;folded_total?:number;folded_banter_total?:number;showing_folded_banter?:boolean;search_meta?:SearchMeta;folded_groups?:{id:string;label:string;count:number}[];suggested_excludes?:{id:string;label:string}[];excluded_groups?:{id:string;label:string}[];excluded_terms?:string[];conflict_mode?:string;showing_folded?:boolean};
export type Mine={v:number;uid:string;nick:string;revision:number;updated?:string;books:Record<string,{like:boolean;name:string;ts:string}>;comments:any[];replies:any[];liked:string[]};
export type Marks={mine:Mine;agg:{books:Record<string,any>};path:string;warning?:string};
declare global{interface Window{__QINGJIAN__?:{api:string;error:string;mode?:'choose'|'reader'|'library'}}}
const config=window.__QINGJIAN__;
const supplied=config?.api||new URLSearchParams(location.search).get('api')||'';
export const startupError=config?.error||'';
export let origin=supplied?new URL(supplied).origin:'';
export let session=supplied?new URL(supplied).searchParams.get('token')||'':'';
export const readingMode=config?.mode==='choose'||config?.mode==='reader';
export function connectReader(supplied:string){const url=new URL(supplied);origin=url.origin;session=url.searchParams.get('token')||'';}
export const resource=(route:string)=>origin+route+(route.includes('?')?'&':'?')+'token='+encodeURIComponent(session);
export async function api<T=any>(route:string,data?:unknown,signal?:AbortSignal,keepalive=false):Promise<T>{
 const response=await fetch(origin+route,{method:data===undefined?'GET':'POST',headers:{'Content-Type':'application/json','X-Session':session},body:data===undefined?undefined:JSON.stringify(data),signal,keepalive});
 const value=await response.json();if(!response.ok||value.error)throw new Error(value.error||value.msg||`请求失败 ${response.status}`);return value;
}
export const stamp=()=>new Date().toISOString().slice(0,19).replace('T',' ');
export function cleanTitle(name:string){return name.replace(/(?:\.txt)+$/i,'').replace(/^\d+[.、]\s*/,'')}
export function saveDownload(name:string,text:string){const a=document.createElement('a');a.href=URL.createObjectURL(new Blob([text],{type:'application/json'}));a.download=name;a.click();setTimeout(()=>URL.revokeObjectURL(a.href),1000)}

export async function changeLibrary(){const bridge=(window as any).__TAURI_INTERNALS__;if(!bridge)throw new Error('请从应用中选择目录');await bridge.invoke('change_library');}
