import {useState} from 'react';
import {ChevronRight} from 'lucide-react';

export function Categories({stats,filters,active,onSelect}:{stats:any;filters:any;active:boolean;onSelect:(cls:string[]|null,h:string)=>void}){
 const allKeys=Object.keys(stats?.cls_counts||{});
 const allSelected=active&&!filters.h&&allKeys.length>0&&allKeys.every(key=>filters.cls.includes(key));
 const total=Object.values(stats?.cls_counts||{}).reduce((sum:number,c:any)=>sum+(Number(c.total)||0),0);
 const [expanded,setExpanded]=useState<string[]>(()=>{try{return JSON.parse(localStorage.getItem('qingjian.categories')||'[]')}catch{return []}});
 const [collapsed,setCollapsed]=useState<string[]>([]);

 function toggle(key:string){
  const isOpen=expanded.includes(key)||(active&&filters.cls.length===1&&filters.cls[0]===key&&!collapsed.includes(key));
  const next=isOpen?expanded.filter(k=>k!==key):[...expanded,key];
  setExpanded(next);
  setCollapsed(isOpen?[...collapsed,key]:collapsed.filter(k=>k!==key));
  localStorage.setItem('qingjian.categories',JSON.stringify(next));
 }

 return <>
  <div className="sidebar-section">分类</div>
  <div className="category-list" role="tree" aria-label="书籍分类" data-testid="category-tree">
   <button type="button" role="treeitem" aria-selected={allSelected} className={'category '+(allSelected?'current':'')} onClick={()=>onSelect(null,'')}>
    <span className="folder-dot all"/><span>全部书籍</span><small>{Number(total).toLocaleString()}</small>
   </button>
   {Object.entries(stats?.cls_counts||{}).filter(([k])=>k!=='local').map(([key,c]:[string,any],idx:number)=>{
    const chosen=active&&filters.cls.length===1&&filters.cls[0]===key;
    const open=expanded.includes(key)||(chosen&&!collapsed.includes(key));
    return <div key={key} className="category-group" role="treeitem" aria-expanded={open} aria-selected={chosen&&!filters.h} aria-label={c.name} data-category={key}>
     <div className={'category-parent '+(chosen&&!filters.h?'current':'')}>
      <button type="button" className="category-expand" onClick={()=>toggle(key)} aria-label={(open?'收起':'展开')+c.name}><ChevronRight size={12} className={open?'expanded':''}/></button>
      <button type="button" className="category category-name" onClick={()=>{if(chosen){toggle(key);}else{setExpanded([...new Set([...expanded,key])]);setCollapsed(collapsed.filter(k=>k!==key));}onSelect([key],'');}}>
       <span className={'folder-dot c'+((idx%10)+1)}/><span>{String(c.name).replace(/^TSF[+＋]?/,'').replace('小说','')}</span><small>{c.total?.toLocaleString()}</small>
      </button>
     </div>
     {open&&<div role="group" className="category-children">
      {[['1','有 H',c.youh||0],['2','无 H',c.wuh||0]].map(([h,label,count])=><button
       type="button"
       role="treeitem"
       aria-selected={chosen&&filters.h===h}
       key={h}
       className={'category category-child '+(chosen&&filters.h===h?'current':'')}
       onClick={()=>onSelect([key],String(h))}
      ><span className="subfolder-line"/><span>{label}</span><small>{Number(count).toLocaleString()}</small></button>)}
     </div>}
    </div>;
   })}
  </div>
 </>;
}
