import {Found,TopicCatalog} from './api';

export type SortOption='relevance'|'wc_desc'|'wc_asc'|'newest';
export type ViewKey='library'|'favorites'|'recent'|'new'|'profile';
export type FilterTab='basic'|'risk'|'tags';
export type SettingsTab='general'|'library'|'data';
export type SyntaxShortcutId='phrase'|'order'|'exclude'|'strict-exclude'|'window';

export type FiltersState={
 cls:string[];
 h:string;
 wc:string;
 format:string;
 path:string;
 tags_inc:string[];
 tags_exc:string[];
 blocked_groups:string[];
 topic:string;
 sort:SortOption;
};

export const DEFAULT_FILTERS:FiltersState={
 cls:[],
 h:'',
 wc:'',
 format:'',
 path:'',
 tags_inc:[],
 tags_exc:[],
 blocked_groups:[],
 topic:'',
 sort:'relevance',
};

export const SUPPORTED_FORMATS=['txt','epub','docx','doc','odt','pdf','rtf','html','md','fb2','zip'] as const;

export const VIEW_HEADINGS:Record<ViewKey,string>={
 library:'书库',
 favorites:'收藏',
 recent:'最近阅读',
 new:'新加入',
 profile:'我的笔记',
};

export const SORT_OPTIONS:{value:SortOption;label:string}[]=[
 {value:'relevance',label:'相关度'},
 {value:'wc_desc',label:'字数降序'},
 {value:'wc_asc',label:'字数升序'},
 {value:'newest',label:'最新加入'},
];

export const H_OPTIONS:[string,string][]=[
 ['','全部'],
 ['1','有 H'],
 ['2','无 H'],
];

export const WC_OPTIONS:[string,string][]=[
 ['','全部'],
 ['lt3','3 万以下'],
 ['3to30','3–30 万'],
 ['30to100','30–100 万'],
 ['gt100','100 万以上'],
];

export const H_LABELS:Record<string,string>={'1':'有 H','2':'无 H'};
export const WC_LABELS:Record<string,string>={
 lt3:'3 万以下',
 '3to30':'3–30 万',
 '30to100':'30–100 万',
 gt100:'100 万以上',
};

export const SYNTAX_SHORTCUTS:{id:SyntaxShortcutId;label:string}[]=[
 {id:'phrase',label:'"短语"'},
 {id:'order',label:'A >> B'},
 {id:'exclude',label:'-排除'},
 {id:'strict-exclude',label:'--严格排除'},
 {id:'window',label:'~200字'},
];

export function cloneDefaultFilters(allCatKeys:string[]=[]):FiltersState{
 return {
  ...DEFAULT_FILTERS,
  cls:[...allCatKeys],
  tags_inc:[],
  tags_exc:[],
  blocked_groups:[],
 };
}

export function normalizeFilters(raw:unknown):FiltersState{
 if(!raw||typeof raw!=='object')return cloneDefaultFilters();
 const obj=raw as Partial<FiltersState>;
 const sort:SortOption=obj.sort==='wc_desc'||obj.sort==='wc_asc'||obj.sort==='newest'?obj.sort:'relevance';
 return {
  cls:Array.isArray(obj.cls)?obj.cls.filter((x):x is string=>typeof x==='string'):[],
  h:typeof obj.h==='string'?obj.h:'',
  wc:typeof obj.wc==='string'?obj.wc:'',
  format:typeof obj.format==='string'?obj.format:'',
  path:typeof obj.path==='string'?obj.path:'',
  tags_inc:Array.isArray(obj.tags_inc)?obj.tags_inc.filter((x):x is string=>typeof x==='string'):[],
  tags_exc:Array.isArray(obj.tags_exc)?obj.tags_exc.filter((x):x is string=>typeof x==='string'):[],
  blocked_groups:Array.isArray(obj.blocked_groups)?obj.blocked_groups.filter((x):x is string=>typeof x==='string'):[],
  topic:typeof obj.topic==='string'?obj.topic:'',
  sort,
 };
}

export function isCategorySubset(filters:FiltersState,allCatKeys:string[]):boolean{
 return Boolean(filters.cls.length&&allCatKeys.length&&filters.cls.length<allCatKeys.length);
}

export function countBasicFilters(filters:FiltersState,allCatKeys:string[]):number{
 return (filters.h?1:0)+(filters.wc?1:0)+(filters.format?1:0)+(filters.path.trim()?1:0)+(isCategorySubset(filters,allCatKeys)?1:0);
}

export function countRiskFilters(filters:FiltersState):number{
 return filters.blocked_groups.length;
}

export function countTagFilters(filters:FiltersState):number{
 return filters.tags_inc.length+filters.tags_exc.length;
}

export function countActiveFilters(filters:FiltersState,allCatKeys:string[]):number{
 return countBasicFilters(filters,allCatKeys)+countRiskFilters(filters)+countTagFilters(filters)+(filters.topic?1:0);
}

export function insertSearchSyntax(current:string,id:SyntaxShortcutId):{text:string;caret:number}{
 const trimmed=current.trimEnd();
 const sep=trimmed?' ':'';
 switch(id){
  case 'phrase':{
   const text=`${trimmed}${sep}""`;
   return {text,caret:text.length-1};
  }
  case 'order':{
   const text=trimmed?`${trimmed} >> `:' >> ';
   return {text,caret:text.length};
  }
  case 'exclude':{
   const text=`${trimmed}${sep}-`;
   return {text,caret:text.length};
  }
  case 'strict-exclude':{
   const text=`${trimmed}${sep}--`;
   return {text,caret:text.length};
  }
  case 'window':{
   if(/(?:^|\s)[~～]\d+$/.test(trimmed)){
    const text=trimmed.replace(/[~～]\d+$/,'~200');
    return {text,caret:text.length};
   }
   const text=`${trimmed}${sep}~200`;
   return {text,caret:text.length};
  }
 }
}

export type ConditionChip={
 key:string;
 kind:'pos'|'neg'|'meta';
 label:string;
 removeLabel?:string;
 patch?:Partial<FiltersState>;
};

export function buildConditionChips(
 committed:string,
 found:Found,
 filters:FiltersState,
 presets:TopicCatalog,
 riskLabels:Record<string,string>,
 allCatKeys:string[],
):ConditionChip[]{
 const chips:ConditionChip[]=[];
 const meta=found.search_meta;
 const topicLabel=presets.presets.find(p=>p.id===filters.topic)?.label||filters.topic;

 if(committed.trim()&&meta){
  if(meta.ordered){
   chips.push({
    key:'meta:ordered',
    kind:'meta',
    label:meta.positive_terms.join(' >> '),
   });
  }
  if(meta.excluded_terms?.length){
   meta.excluded_terms.forEach(term=>{
    const strict=meta.strict_excluded_terms?.includes(term);
    chips.push({
     key:`neg:${term}`,
     kind:'neg',
     label:`${strict?'--严格排除:':'-排除:'}${term}`,
    });
   });
  }
 }

 if(filters.topic){
  chips.push({
   key:`topic:${filters.topic}`,
   kind:'meta',
   label:`题材:${topicLabel}`,
   removeLabel:'移除题材',
   patch:{topic:''},
  });
 }
 filters.tags_inc.forEach(tag=>{
  chips.push({
   key:`ti:${tag}`,
   kind:'pos',
   label:`+${tag}`,
   removeLabel:`移除标签 ${tag}`,
   patch:{tags_inc:filters.tags_inc.filter(x=>x!==tag)},
  });
 });
 filters.tags_exc.forEach(tag=>{
  chips.push({
   key:`te:${tag}`,
   kind:'neg',
   label:`-${tag}`,
   removeLabel:`移除排除标签 ${tag}`,
   patch:{tags_exc:filters.tags_exc.filter(x=>x!==tag)},
  });
 });
 filters.blocked_groups.forEach(group=>{
  const label=riskLabels[group]||group;
  chips.push({
   key:`bg:${group}`,
   kind:'neg',
   label:`排雷:${label}`,
   removeLabel:`取消屏蔽 ${label}`,
   patch:{blocked_groups:filters.blocked_groups.filter(x=>x!==group)},
  });
 });
 if(filters.h){
  const label=H_LABELS[filters.h]||filters.h;
  chips.push({key:`h:${filters.h}`,kind:'meta',label,removeLabel:`移除 ${label}`,patch:{h:''}});
 }
 if(filters.wc){
  const label=WC_LABELS[filters.wc]||filters.wc;
  chips.push({key:`wc:${filters.wc}`,kind:'meta',label:`字数:${label}`,removeLabel:'移除字数筛选',patch:{wc:''}});
 }
 if(filters.format){
  const label=filters.format.toUpperCase();
  chips.push({key:`fmt:${filters.format}`,kind:'meta',label:`格式:${label}`,removeLabel:'移除格式筛选',patch:{format:''}});
 }
 if(filters.path.trim()){
  chips.push({key:`path:${filters.path}`,kind:'meta',label:`路径:${filters.path.trim()}`,removeLabel:'移除路径筛选',patch:{path:''}});
 }
 if(isCategorySubset(filters,allCatKeys)){
  chips.push({
   key:'cls:subset',
   kind:'meta',
   label:`分类 ${filters.cls.length}/${allCatKeys.length}`,
   removeLabel:'重置目录分类',
   patch:{cls:[...allCatKeys]},
  });
 }
 return chips;
}

export function extractHighlightTokens(term:string,terms?:string[]):string[]{
 const raw=terms?.length
  ?terms
  :term.trim().replace(/>>|》》|→/g,' ').split(/[\s，、,；;+＋。]+/).filter(t=>t&&!t.startsWith('-')&&!t.startsWith('－')&&!/^[~～]\d+$/.test(t)).map(t=>t.replace(/^["“]|["”]$/g,''));
 return [...new Set(raw.filter(Boolean))].sort((a,b)=>b.length-a.length);
}

export function stripChapterPrefix(text:string,chapter?:string|null):string{
 if(!chapter)return text;
 const prefix=`【${chapter}】`;
 return text.startsWith(prefix)?text.slice(prefix.length):text;
}

export function formatWords(n:number):string{
 return n>=10000?(n/10000).toFixed(1)+' 万字':n.toLocaleString()+' 字';
}

export function pathBasename(path:string):string{
 return path.split(/[\\/]/).pop()||path;
}

export function formatFileSize(n:number):string{
 return n>=1048576?(n/1048576).toFixed(1)+' MB':n>=1024?(n/1024).toFixed(0)+' KB':n+' B';
}

export function spineColor(cls:string):string{
 const palette=['#a5937d','#8b9b8d','#8b869b','#8397ab','#a48e9e','#7d9ba0','#b09d7a','#aa9380','#8b91a5','#ab9297'];
 let hash=0;
 for(let i=0;i<cls.length;i++)hash=(hash*31+cls.charCodeAt(i))>>>0;
 return palette[hash%palette.length];
}
