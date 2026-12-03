import React,{useEffect,useRef,useState} from 'react';
import {ChevronDown,History,Search,ShieldAlert,Shuffle,SlidersHorizontal,Tag,X} from 'lucide-react';
import {TopicCatalog} from './api';
import {
 ConditionChip,
 FiltersState,
 FilterTab,
 SYNTAX_SHORTCUTS,
 SyntaxShortcutId,
 ViewKey,
 insertSearchSyntax,
} from './searchState';

type Props={
 view:ViewKey;
 heading:string;
 query:string;
 filters:FiltersState;
 filterCount:number;
 riskCount:number;
 tagCount:number;
 filterOpen:boolean;
 presets:TopicCatalog;
 searchHistory:string[];
 conditionChips:ConditionChip[];
 inputRef:React.RefObject<HTMLInputElement|null>;
 onQueryChange:(value:string)=>void;
 onCommitQuery:(value:string)=>void;
 onClearQuery:()=>void;
 onClearHistory:()=>void;
 onSelectTopic:(topicId:string)=>void;
 onPatchFilters:(patch:Partial<FiltersState>)=>void;
 onResetConditions:()=>void;
 onOpenFilters:(tab:FilterTab)=>void;
 onRandom:()=>void;
};

export function SearchBar({
 view,
 heading,
 query,
 filters,
 filterCount,
 riskCount,
 tagCount,
 filterOpen,
 presets,
 searchHistory,
 conditionChips,
 inputRef,
 onQueryChange,
 onCommitQuery,
 onClearQuery,
 onClearHistory,
 onSelectTopic,
 onPatchFilters,
 onResetConditions,
 onOpenFilters,
 onRandom,
}:Props){
 const [popoverOpen,setPopoverOpen]=useState(false);
 const [topicsOpen,setTopicsOpen]=useState(false);
 const wrapRef=useRef<HTMLDivElement>(null);

 useEffect(()=>{
  const onKey=(e:KeyboardEvent)=>{
   if(e.key==='Escape'){
    setPopoverOpen(false);
    setTopicsOpen(false);
   }
  };
  const onPointerDown=(e:MouseEvent)=>{
   if(wrapRef.current&&!wrapRef.current.contains(e.target as Node)){
    setPopoverOpen(false);
    setTopicsOpen(false);
   }
  };
  window.addEventListener('keydown',onKey);
  window.addEventListener('mousedown',onPointerDown);
  return()=>{
   window.removeEventListener('keydown',onKey);
   window.removeEventListener('mousedown',onPointerDown);
  };
 },[]);

 const topicLabel=presets.presets.find(p=>p.id===filters.topic)?.label||'';
 const showReset=Boolean(conditionChips.some(c=>c.patch));

 function applySyntax(id:SyntaxShortcutId){
  const next=insertSearchSyntax(query,id);
  onQueryChange(next.text);
  requestAnimationFrame(()=>{
   const el=inputRef.current;
   if(el){
    el.focus();
    el.setSelectionRange(next.caret,next.caret);
   }
  });
 }

 return <header className="workspace-command" ref={wrapRef} data-testid="workspace-header">
  <div className="workspace-top-row">
   <h1 className="workspace-title">{heading}</h1>

   <div className="search-field-wrap" role="search" aria-label="书库搜索">
    <div className="search-field">
     <Search size={16} aria-hidden="true"/>
     <input
      ref={inputRef}
      value={query}
      data-testid="search-input"
      placeholder="搜书名、剧情或正文内容…"
      aria-label="搜索书库"
      onFocus={()=>{if(searchHistory.length)setPopoverOpen(true);}}
      onChange={e=>onQueryChange(e.target.value)}
      onKeyDown={e=>{
       if(e.key==='Enter'){
        onCommitQuery(query);
        setPopoverOpen(false);
       }
      }}
     />
     {query
      ?<button type="button" className="icon-button small" data-testid="search-clear" aria-label="清空搜索" onClick={onClearQuery}><X size={14}/></button>
      :<kbd aria-hidden="true">Ctrl K</kbd>}
     <button
      type="button"
      className={'icon-button small'+(popoverOpen?' active':'')}
      data-testid="search-popover-toggle"
      aria-label="搜索历史与语法"
      aria-expanded={popoverOpen}
      onClick={()=>setPopoverOpen(v=>!v)}
     >
      <History size={14}/>
     </button>
    </div>

    {popoverOpen&&<div className="search-history-popover" data-testid="search-popover" onMouseDown={e=>e.preventDefault()}>
     {searchHistory.length>0&&<div className="search-popover-section">
      <div className="search-history-head">
       <span>最近搜索</span>
       <button type="button" className="text-button" onClick={()=>onClearHistory()}>清空</button>
      </div>
      <div className="search-history-list">
       {searchHistory.map(item=><button
        type="button"
        key={item}
        className="search-history-row"
        onClick={()=>{onCommitQuery(item);setPopoverOpen(false);}}
       >
        <History size={12} aria-hidden="true"/><span>{item}</span>
       </button>)}
      </div>
     </div>}
     <div className="search-syntax-row" role="group" aria-label="插入搜索语法">
      <span className="syntax-label">语法</span>
      {SYNTAX_SHORTCUTS.map(item=><button
       type="button"
       key={item.id}
       className="syntax-pill"
       data-testid={`syntax-${item.id}`}
       onClick={()=>applySyntax(item.id)}
      >{item.label}</button>)}
     </div>
    </div>}
   </div>

   <div className="header-actions">
    {view==='library'&&presets.presets.length>0&&<button
     type="button"
     className={'toolbar-button'+(topicsOpen||filters.topic?' on':'')}
     data-testid="toggle-topics"
     aria-expanded={topicsOpen}
     aria-controls="topic-panel"
     onClick={()=>setTopicsOpen(v=>!v)}
    >
     <span>{topicLabel|| '题材'}</span>
     <ChevronDown size={13} className={topicsOpen?'flipped':''} aria-hidden="true"/>
    </button>}

    <button
     type="button"
     className={'toolbar-button'+(riskCount?' on-neg':'')}
     data-testid="open-risk-filters"
     aria-label="排雷屏蔽"
     onClick={()=>onOpenFilters('risk')}
    >
     <ShieldAlert size={14} aria-hidden="true"/><span>排雷</span>{riskCount>0&&<small>{riskCount}</small>}
    </button>

    <button
     type="button"
     className={'toolbar-button'+(tagCount?' on':'')}
     data-testid="open-tag-filters"
     aria-label="标签筛选"
     onClick={()=>onOpenFilters('tags')}
    >
     <Tag size={14} aria-hidden="true"/><span>标签</span>{tagCount>0&&<small>{tagCount}</small>}
    </button>

    <button
     type="button"
     className={'toolbar-button'+(filterCount?' on':'')}
     data-testid="open-filters"
     aria-label="全部筛选"
     aria-expanded={filterOpen}
     onClick={()=>onOpenFilters('basic')}
    >
     <SlidersHorizontal size={14} aria-hidden="true"/><span>筛选</span>{filterCount>0&&<small>{filterCount}</small>}
    </button>

    <button type="button" className="toolbar-button" data-testid="random-books" aria-label="随机五本" onClick={onRandom}>
     <Shuffle size={14} aria-hidden="true"/><span>随机</span>
    </button>
   </div>
  </div>

  {topicsOpen&&view==='library'&&presets.presets.length>0&&<div id="topic-panel" className="topic-panel" data-testid="topic-panel" role="region" aria-label="题材分类">
   <div className="topic-panel-grid">
    {presets.categories.map(cat=><div key={cat.id} className="topic-group-row">
     <span className="topic-group-label">{cat.label}</span>
     <div className="topic-group-items">
      {presets.presets.filter(p=>p.category===cat.id).map(p=>{
       const active=filters.topic===p.id;
       return <button
        type="button"
        key={p.id}
        aria-pressed={active}
        className={'topic-chip'+(active?' active':'')}
        onClick={()=>{onSelectTopic(active?'':p.id);setTopicsOpen(false);}}
       >{p.label}</button>;
      })}
     </div>
    </div>)}
   </div>
  </div>}

  {conditionChips.length>0&&<div className="condition-bar" data-testid="condition-bar" role="region" aria-label="当前筛选条件">
   <div className="condition-chips">
    {conditionChips.map(chip=><span key={chip.key} className={`condition-chip ${chip.kind}`} data-chip={chip.key}>
     <span>{chip.label}</span>
     {chip.patch&&<button type="button" aria-label={chip.removeLabel||`移除 ${chip.label}`} onClick={()=>onPatchFilters(chip.patch!)}><X size={11}/></button>}
    </span>)}
   </div>
   {showReset&&<button type="button" className="text-button condition-reset" data-testid="clear-conditions" onClick={onResetConditions}>清空筛选</button>}
  </div>}
 </header>;
}
