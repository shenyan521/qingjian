import React,{useCallback,useEffect,useMemo,useRef,useState} from 'react';
import {createRoot} from 'react-dom/client';
import {
 ArrowRight,
 ArrowUpRight,
 BookOpen,
 Copy,
 Download,
 FileText,
 FolderOpen,
 History,
 Inbox,
 LibraryBig,
 MessageSquare,
 Search,
 Settings2,
 Star,
 X,
} from 'lucide-react';
import {
 Book,
 BookFile,
 Found,
 Result,
 SemanticStatus,
 TopicCatalog,
 api,
 changeLibrary,
 cleanTitle,
 origin,
 saveDownload,
 startupError,
} from './api';
import {useMarks} from './marks';
import {Comments,Filters,Settings} from './Panels';
import {Reader} from './Reader';
import {Categories} from './Categories';
import {LibraryProgress} from './LibraryProgress';
import {flushReadingProgress} from './readingProgressStore';
import {flushReaderDefaults} from './readerPreferencesStore';
import {SearchPageSize,SearchResults,loadSearchPageSize} from './SearchResults';
import {SearchBar} from './SearchBar';
import {BookDetail,Highlight} from './BookDetail';
import {
 FilterTab,
 FiltersState,
 SettingsTab,
 VIEW_HEADINGS,
 ViewKey,
 buildConditionChips,
 cloneDefaultFilters,
 countActiveFilters,
 countRiskFilters,
 countTagFilters,
 formatFileSize,
 formatWords,
 normalizeFilters,
 pathBasename,
 spineColor,
} from './searchState';
import './style.css';
import {Startup} from './Startup';

function loadStoredFilters():FiltersState{
 try{
  return normalizeFilters(JSON.parse(localStorage.getItem('qingjian.filters')||'{}'));
 }catch{
  return cloneDefaultFilters();
 }
}

function loadStoredHistory():string[]{
 try{
  const parsed=JSON.parse(localStorage.getItem('qingjian.search.history')||'[]');
  return Array.isArray(parsed)?parsed.filter((x):x is string=>typeof x==='string').slice(0,12):[];
 }catch{
  return [];
 }
}

function App(){
 const [ready,setReady]=useState(false);
 const [bootError,setBootError]=useState(startupError);
 const [stats,setStats]=useState<any>(null);
 const [library,setLibrary]=useState<any>(null);
 const [semantic,setSemantic]=useState<SemanticStatus|null>(null);

 const [view,setView]=useState<ViewKey>('library');
 const [query,setQuery]=useState('');
 const [committed,setCommitted]=useState('');
 const [showFolded,setShowFolded]=useState(false);
 const [filters,setFilters]=useState<FiltersState>(loadStoredFilters);
 const [page,setPage]=useState(1);
 const [pageSize,setPageSize]=useState<SearchPageSize>(loadSearchPageSize);

 const [found,setFound]=useState<Found>({results:[],total:0,page:1,size:40});
 const [random,setRandom]=useState<Result[]|null>(null);
 const [busy,setBusy]=useState(false);
 const [selected,setSelected]=useState<Book|null>(null);
 const [detail,setDetail]=useState<Book|null>(null);

 const [filterOpen,setFilterOpen]=useState(false);
 const [filterTab,setFilterTab]=useState<FilterTab>('basic');
 const [settingsOpen,setSettingsOpen]=useState(false);
 const [settingsTab,setSettingsTab]=useState<SettingsTab>('general');
 const [commentBook,setCommentBook]=useState<Book|null>(null);
 const [reader,setReader]=useState<{book:Book;file:BookFile;jumpQuery?:string}|null>(null);
 const [context,setContext]=useState<{x:number;y:number;book:Book}|null>(null);
 const [fileChoice,setFileChoice]=useState<{book:Book;files:BookFile[]}|null>(null);
 const [archive,setArchive]=useState<{file:BookFile;book:Book;members:any[]}|null>(null);
 const [archiveBusy,setArchiveBusy]=useState(false);

 const [toast,setToast]=useState('');
 const [theme,setTheme]=useState(()=>localStorage.getItem('qingjian.theme')||'light');
 const [profileTab,setProfileTab]=useState<'comments'|'replies'>('comments');
 const [readingRevision,setReadingRevision]=useState(0);
 const [presets,setPresets]=useState<TopicCatalog>({categories:[],presets:[]});
 const [riskLabels,setRiskLabels]=useState<Record<string,string>>({});
 const [searchHistory,setSearchHistory]=useState<string[]>(loadStoredHistory);

 const searchInput=useRef<HTMLInputElement>(null);
 const sequence=useRef(0);
 const selectedRef=useRef<Book|null>(null);
 const toastTimer=useRef<ReturnType<typeof setTimeout>|undefined>(undefined);
 const controller=useRef<AbortController|null>(null);
 const inventoryRevision=useRef(-1);

 const notify=useCallback((msg:string)=>{
  setToast(msg);
  clearTimeout(toastTimer.current);
  toastTimer.current=setTimeout(()=>setToast(''),6500);
 },[]);

 const marks=useMarks(notify,ready);
 selectedRef.current=selected;

 useEffect(()=>{
  let closing=false;
  const close=async()=>{
   if(closing)return;
   closing=true;
   window.dispatchEvent(new Event('qingjian-save-position'));
   let timeout:ReturnType<typeof setTimeout>|undefined;
   await Promise.race([
    Promise.allSettled([flushReadingProgress(),marks.flush(),flushReaderDefaults()]),
    new Promise(resolve=>{timeout=setTimeout(resolve,1800);}),
   ]);
   if(timeout)clearTimeout(timeout);
   try{await (window as any).__TAURI_INTERNALS__?.invoke('finish_close');}
   catch(e:any){closing=false;notify(e.message);}
  };
  (window as any).__QINGJIAN_CLOSE_READY__=true;
  window.addEventListener('qingjian-close-request',close);
  return()=>{
   (window as any).__QINGJIAN_CLOSE_READY__=false;
   window.removeEventListener('qingjian-close-request',close);
  };
 },[marks.flush,notify]);

 useEffect(()=>{
  let stopped=false,timer:ReturnType<typeof setTimeout>|undefined,attempts=0;
  async function boot(){
   try{
    await api('/api/health');
    await flushReadingProgress().catch(e=>notify(e.message));
    if(stopped)return;
    setReady(true);
    const [s,l,p,cf,sem]=await Promise.all([
     api('/api/stat'),
     api('/api/library'),
     api<TopicCatalog>('/api/presets').catch(()=>({categories:[],presets:[]})),
     api<any>('/api/conflicts').catch(()=>({groups:[]})),
     api<SemanticStatus>('/api/semantic/status').catch(()=>null),
    ]);
    if(!stopped){
     setStats(s);
     setLibrary(l);
     setPresets(p);
     if(sem)setSemantic(sem);
     else if(l?.semantic)setSemantic(l.semantic);
     const map:Record<string,string>={};
     for(const g of cf.groups||[])map[g.id]=g.label;
     setRiskLabels(map);
    }
   }catch(e:any){
    if(stopped)return;
    if(++attempts>60){setBootError(e.message);return;}
    timer=setTimeout(boot,200);
   }
  }
  if(!startupError&&origin)boot();
  else if(!startupError)setBootError('未找到内置搜索内核，请从青简应用启动');
  return()=>{stopped=true;clearTimeout(timer);};
 },[notify]);

 const refresh=useCallback(async()=>{
  try{
   const [l,s]=await Promise.all([api('/api/library'),api('/api/stat')]);
   setLibrary(l);
   setStats(s);
   if(l?.semantic)setSemantic(l.semantic);
  }catch(e:any){notify(e.message);}
 },[notify]);

 useEffect(()=>{
  if(!ready)return;
  let stopped=false,timer:ReturnType<typeof setTimeout>|undefined,active:AbortController|undefined;
  async function poll(){
   let delay=2500;
   const c=new AbortController();
   active=c;
   const timeout=setTimeout(()=>c.abort(),4000);
   try{
    const l=await api('/api/library/progress',undefined,c.signal);
    if(stopped)return;
    setLibrary((previous:any)=>({...previous,...l}));
    delay=l.scanning?250:4000;
    if(inventoryRevision.current!==l.inventory_revision){
     inventoryRevision.current=l.inventory_revision;
     api('/api/stat').then(s=>{if(!stopped)setStats(s);}).catch(()=>{});
     api('/api/library').then(s=>{if(!stopped){setLibrary((previous:any)=>({...previous,...s}));if(s?.semantic)setSemantic(s.semantic);}}).catch(()=>{});
    }
   }catch{}finally{
    clearTimeout(timeout);
    if(!stopped)timer=setTimeout(poll,delay);
   }
  }
  poll();
  return()=>{stopped=true;clearTimeout(timer);active?.abort();};
 },[ready]);

 useEffect(()=>{
  localStorage.setItem('qingjian.theme',theme);
  const effective=theme==='system'?(matchMedia('(prefers-color-scheme:dark)').matches?'dark':'light'):theme;
  document.documentElement.dataset.theme=effective;
 },[theme]);

 useEffect(()=>{localStorage.setItem('qingjian.filters',JSON.stringify(filters));},[filters]);
 useEffect(()=>{try{localStorage.setItem('qingjian.search.history',JSON.stringify(searchHistory));}catch{}},[searchHistory]);

 useEffect(()=>{
  const t=setTimeout(()=>{
   setCommitted(query);
   setPage(1);
   setShowFolded(false);
   setRandom(null);
  },180);
  return()=>clearTimeout(t);
 },[query]);

 useEffect(()=>{
  const trimmed=committed.trim();
  if(trimmed.length>=2){
   setSearchHistory(prev=>[trimmed,...prev.filter(x=>x!==trimmed)].slice(0,12));
  }
 },[committed]);

 useEffect(()=>{
  setPage(1);
  setShowFolded(false);
  setRandom(null);
 },[filters,view]);

 useEffect(()=>{
  if(!ready||view==='profile')return;
  const seq=++sequence.current;
  controller.current?.abort();
  const c=new AbortController();
  controller.current=c;
  setBusy(true);
  const request={
   q:committed,
   page:pageSize===0?1:page,
   size:pageSize||40,
   all_results:pageSize===0,
   scope:'all',
   view,
   filter_banter:true,
   proximity:'scene',
   show_folded:showFolded,
   ...filters,
  };
  api<Found>('/api/find',request,c.signal).then(result=>{
   if(seq!==sequence.current)return;
   const lastPage=pageSize?Math.max(1,Math.ceil(result.total/pageSize)):1;
   if(page>lastPage){setPage(lastPage);return;}
   setFound(result);
   setBusy(false);
   if(result.results.length){
    const stillVisible=selectedRef.current&&result.results.some(x=>x.book.bid===selectedRef.current?.bid);
    if(!stillVisible)setSelected(result.results[0].book);
   }
   if(result.semantic_used){
    api<SemanticStatus>('/api/semantic/status').then(setSemantic).catch(()=>{});
   }
  }).catch((e:any)=>{
   if(e.name!=='AbortError'){notify(e.message);setBusy(false);}
  });
  return()=>{c.abort();};
 },[ready,committed,page,pageSize,filters,view,showFolded,marks.mine.books,library?.inventory_revision,readingRevision,notify]);

 useEffect(()=>{
  if(!selected){setDetail(null);return;}
  let active=true;
  setDetail(null);
  api<any>('/api/book?bid='+encodeURIComponent(selected.bid))
   .then(d=>{if(active)setDetail(d.book||selected);})
   .catch(e=>notify(e.message));
  return()=>{active=false;};
 },[selected?.bid,library?.scanning,readingRevision,notify]);

 useEffect(()=>{
  const close=()=>setContext(null);
  const key=(e:KeyboardEvent)=>{
   if((e.ctrlKey||e.metaKey)&&e.key.toLowerCase()==='k'){
    e.preventDefault();
    searchInput.current?.focus();
    searchInput.current?.select();
   }
   if(e.key==='Escape'){
    setContext(null);
    setFilterOpen(false);
    setSettingsOpen(false);
    setCommentBook(null);
    setFileChoice(null);
    setArchive(null);
   }
  };
  window.addEventListener('click',close);
  window.addEventListener('keydown',key);
  return()=>{window.removeEventListener('click',close);window.removeEventListener('keydown',key);};
 },[]);

 function changeView(next:ViewKey){
  setView(next);
  setSelected(null);
  setQuery('');
  setCommitted('');
  setRandom(null);
  setPage(1);
 }

 function changePageSize(value:SearchPageSize){
  setPageSize(value);
  setPage(1);
  setRandom(null);
  try{localStorage.setItem('qingjian.search.pageSize',String(value));}catch{}
 }

 function openFiltersAt(tab:FilterTab){
  setFilterTab(tab);
  setFilterOpen(true);
 }

 function openSettingsAt(tab:SettingsTab){
  setSettingsTab(tab);
  setSettingsOpen(true);
 }

 async function read(b:Book,f?:BookFile,jumpQuery?:string){
  try{
   await flushReadingProgress().catch(e=>notify(e.message));
   const d=(await api<any>('/api/book?bid='+encodeURIComponent(b.bid))).book;
   const files=(d.desktop_files||[]).filter((x:BookFile)=>x.present);
   const remembered=files.find((x:BookFile)=>x.id===d.progress?.fid);
   if(!f&&!remembered&&files.length>1){setFileChoice({book:b,files});return;}
   const chosen=f||remembered||files[0];
   if(!chosen)throw new Error('未找到书籍文件，请重新检测书库');
   if(chosen.format==='zip'){
    if(!f&&d.progress?.archive_member){await openArchiveMember(chosen,b,d.progress.archive_member);return;}
    setArchive({file:chosen,book:b,members:[]});
    await listArchive(chosen,b);
    return;
   }
   setFileChoice(null);
   setReader({book:b,file:chosen,jumpQuery});
  }catch(e:any){notify(e.message);}
 }

 async function listArchive(file:BookFile,b:Book){
  setArchiveBusy(true);
  try{const d=await api('/api/archive',{fid:file.id});setArchive({file,book:b,members:d.members});}
  catch(e:any){notify(e.message);}
  finally{setArchiveBusy(false);}
 }

 async function openArchiveMember(archiveFile:BookFile,b:Book,member:string){
  const d=await api('/api/archive-read',{fid:archiveFile.id,member});
  const file=await api<BookFile>('/api/file?fid='+d.fid);
  setFileChoice(null);
  setReader({book:{...b,bid:file.bid,name:cleanTitle(pathBasename(member))},file});
  setArchive(null);
 }

 async function readArchive(member:string){
  if(!archive)return;
  setArchiveBusy(true);
  try{await openArchiveMember(archive.file,archive.book,member);}
  catch(e:any){notify(e.message);}
  finally{setArchiveBusy(false);}
 }

 async function randomBooks(){
  try{
   const d=await api<any>('/api/random?'+new URLSearchParams({n:'5',cls:filters.cls.join(','),h:filters.h,wc:filters.wc}));
   setRandom(d.books.map((book:Book)=>({book,score:0,hits:[]})));
   if(d.books.length)setSelected(d.books[0]);
  }catch(e:any){notify(e.message);}
 }

 function toggleLike(b:Book){marks.like(b.bid,b.name);}
 function countComments(bid:string){return marks.mine.comments.filter(c=>c.bid===bid).length;}

 function toggleTagFilter(tag:string){
  setFilters(prev=>{
   const exists=prev.tags_inc.includes(tag);
   return {
    ...prev,
    tags_inc:exists?prev.tags_inc.filter(x=>x!==tag):[...prev.tags_inc,tag],
    tags_exc:prev.tags_exc.filter(x=>x!==tag),
   };
  });
 }

 const allCatKeys=useMemo(()=>Object.keys(stats?.cls_counts||{}),[stats]);
 const filterCount=countActiveFilters(filters,allCatKeys);
 const riskCount=countRiskFilters(filters);
 const tagCount=countTagFilters(filters);
 const results=random||found.results;
 const currentHits=results.find(x=>x.book.bid===selected?.bid)?.hits||[];
 const shown=detail||selected;
 const highlightTerms=found.search_meta?.positive_terms;
 const readerJumpQuery=reader?.jumpQuery||currentHits[0]?.hl?.[0]||highlightTerms?.[0]||committed;
 const favoriteCount=Object.values(marks.mine.books).filter(b=>b.like).length;

 const conditionChips=useMemo(
  ()=>buildConditionChips(committed,found,filters,presets,riskLabels,allCatKeys),
  [committed,found,filters,presets,riskLabels,allCatKeys],
 );

 function resetFilterConditions(){
  setFilters(cloneDefaultFilters(allCatKeys));
  setPage(1);
  setShowFolded(false);
  setRandom(null);
 }

 function stepSelection(currentIndex:number,delta:number){
  const nextIndex=currentIndex+delta;
  if(nextIndex<0||nextIndex>=results.length)return;
  setSelected(results[nextIndex].book);
 }

 if(reader){
  return <>
   <Reader
    book={reader.book}
    file={reader.file}
    query={readerJumpQuery}
    onClose={()=>{setReader(null);flushReadingProgress().then(()=>{setReadingRevision(v=>v+1);refresh();}).catch(e=>notify(e.message));}}
    onError={notify}
   />
   {toast&&<div className="toast" role="status"><span>{toast}</span><button type="button" aria-label="关闭提示" onClick={()=>setToast('')}><X size={15}/></button></div>}
  </>;
 }

 const primaryNav:[ViewKey,typeof LibraryBig,string,number|null][]=[
  ['library',LibraryBig,'书库',null],
  ['favorites',Star,'收藏',favoriteCount||null],
  ['recent',History,'最近阅读',null],
  ['new',Inbox,'新加入',null],
 ];

 return <div className="app-shell" data-view={view} data-ready={ready?'true':'false'}>
  <aside className="sidebar" aria-label="书库导航">
   <div className="brand"><span className="brand-icon"><BookOpen size={20} strokeWidth={1.7}/></span><span>青简</span></div>
   <nav aria-label="主视图">
    {primaryNav.map(([key,Icon,label,count])=>
     <button
      type="button"
      key={key}
      data-testid={`nav-${key}`}
      aria-current={view===key?'page':undefined}
      className={'nav-item '+(view===key?'selected':'')}
      onClick={()=>changeView(key)}
     >
      <Icon size={16} aria-hidden="true"/><span>{label}</span>{count&&<small>{count}</small>}
     </button>
    )}
   </nav>
   <Categories
    stats={stats}
    filters={{...filters,cls:filters.cls.length?filters.cls:allCatKeys}}
    active={view==='library'}
    onSelect={(cls,h)=>{changeView('library');setFilters(prev=>({...prev,cls:cls||[],h}));}}
   />
   <div className="sidebar-spacer"/>
   <nav aria-label="个人记录">
    <button
     type="button"
     data-testid="nav-profile"
     aria-current={view==='profile'?'page':undefined}
     className={'nav-item '+(view==='profile'?'selected':'')}
     onClick={()=>changeView('profile')}
    ><MessageSquare size={16} aria-hidden="true"/><span>我的笔记</span></button>
   </nav>
   <LibraryProgress library={library} compact/>
   <div className="sidebar-bottom">
    <button
     type="button"
     className="library-status"
     data-testid="sidebar-status"
     aria-label="书库与语义状态"
     onClick={()=>openSettingsAt('library')}
    >
     <span className={'status-dot'+(semantic?.loaded?' active':'')}/>
     <span>{!ready?'正在打开':`${(library?.files||0).toLocaleString()} 本`}</span>
    </button>
    <button type="button" className="icon-button" data-testid="open-settings" aria-label="设置" title="设置" onClick={()=>openSettingsAt('general')}>
     <Settings2 size={16}/>
    </button>
   </div>
  </aside>

  <main className="workspace" aria-label={VIEW_HEADINGS[view]}>
   {bootError?<div className="boot-state" role="alert"><BookOpen size={35}/><h2>无法打开书库</h2><p>{bootError}</p><button type="button" className="primary" onClick={()=>changeLibrary().catch(e=>notify(e.message))}>选择书库</button></div>
   :!ready?<div className="boot-state" role="status"><span className="spinner"/><span>正在打开书库</span></div>
   :<>
    {view==='profile'?<header className="workspace-command compact-header" data-testid="workspace-header">
     <div className="workspace-top-row"><h1 className="workspace-title">{VIEW_HEADINGS.profile}</h1></div>
    </header>:<SearchBar
     view={view}
     heading={VIEW_HEADINGS[view]}
     query={query}
     filters={filters}
     filterCount={filterCount}
     riskCount={riskCount}
     tagCount={tagCount}
     filterOpen={filterOpen}
     presets={presets}
     searchHistory={searchHistory}
     conditionChips={conditionChips}
     inputRef={searchInput}
     onQueryChange={setQuery}
     onCommitQuery={val=>{setQuery(val);setCommitted(val);setPage(1);setShowFolded(false);setRandom(null);}}
     onClearQuery={()=>{setQuery('');setCommitted('');}}
     onClearHistory={()=>setSearchHistory([])}
     onSelectTopic={topic=>setFilters(prev=>({...prev,topic}))}
     onPatchFilters={patch=>setFilters(prev=>({...prev,...patch}))}
     onResetConditions={resetFilterConditions}
     onOpenFilters={openFiltersAt}
     onRandom={randomBooks}
    />}

    {view==='profile'?<div className="profile-page" data-testid="profile-page">
     <div className="profile-title">
      <div className="avatar">{(marks.mine.nick||'我').slice(0,1)}</div>
      <input aria-label="昵称" placeholder="设置昵称" value={marks.mine.nick} onChange={e=>marks.update(m=>{m.nick=e.target.value;})} maxLength={20}/>
      <span className="profile-uid">{marks.mine.uid}</span>
      <button type="button" className="icon-button" aria-label="导出记录" title="导出记录" onClick={()=>saveDownload('青简个人记录.json',JSON.stringify(marks.mine,null,2))}><Download size={17}/></button>
      <button type="button" className="icon-button" aria-label="复制记录" title="复制记录" onClick={()=>navigator.clipboard.writeText(JSON.stringify(marks.mine,null,2)).then(()=>notify('已复制'))}><Copy size={16}/></button>
     </div>
     <div className="profile-tabs" role="tablist" aria-label="记录分类">
      {([['comments','笔记'],['replies','回复']] as const).map(([key,label])=><button type="button" role="tab" aria-selected={profileTab===key} key={key} className={profileTab===key?'active':''} onClick={()=>setProfileTab(key)}>{label}</button>)}
     </div>
     {profileTab==='comments'
      ?marks.mine.comments.map(c=><button type="button" key={c.cid} className="record-row" onClick={()=>setCommentBook({bid:c.bid,name:c.name} as Book)}><strong>{cleanTitle(c.name||'')}</strong><p>{c.text}</p><time>{c.ts}</time></button>)
      :marks.mine.replies.map(r=><div className="record-row" key={r.rid}><strong>{r.name}</strong><p>{r.text}</p><time>{r.ts}</time></div>)}
     {!marks.mine.comments.length&&profileTab==='comments'&&<div className="subtle-empty"><MessageSquare size={28}/><span>还没有笔记记录</span></div>}
    </div>
    :<div className="library-columns">
     <section className="results-pane" aria-label="书籍列表">
      <SearchResults
       found={found}
       random={random}
       busy={busy}
       pageSize={pageSize}
       onPageSize={changePageSize}
       onPage={setPage}
       onToggleFolded={show=>{setShowFolded(show);setPage(1);}}
       sort={filters.sort}
       onSort={sort=>setFilters(prev=>({...prev,sort:sort as FiltersState['sort']}))}
       resetKey={JSON.stringify([committed,page,pageSize,filters,view,showFolded,random])}
       empty={<div className="subtle-empty"><Search size={26}/><span>{committed?'没有找到匹配的书':'这里还没有书'}</span>{filterCount>0&&<button type="button" className="text-button" onClick={()=>setFilters(cloneDefaultFilters(allCatKeys))}>重置筛选</button>}</div>}
       renderRow={(r,index)=>{
        const b=r.book;
        const isSelected=selected?.bid===b.bid;
        const firstHit=r.hits?.[0];
        return <div
         key={b.bid}
         role="button"
         tabIndex={0}
         aria-label={cleanTitle(b.name)}
         aria-pressed={isSelected}
         data-testid="book-row"
         data-bid={b.bid}
         data-folded={r.folded?'true':'false'}
         className={'book-row '+(r.folded?'folded-row ':'')+(isSelected?'selected':'')}
         onClick={()=>setSelected(b)}
         onDoubleClick={()=>read(b)}
         onKeyDown={e=>{
          if(e.key==='Enter'){e.preventDefault();read(b);}
          else if(e.key==='ArrowDown'){e.preventDefault();stepSelection(index,1);}
          else if(e.key==='ArrowUp'){e.preventDefault();stepSelection(index,-1);}
         }}
         onContextMenu={e=>{e.preventDefault();setSelected(b);setContext({x:Math.min(e.clientX,innerWidth-220),y:Math.min(e.clientY,innerHeight-240),book:b});}}
        >
         <div className="book-spine" style={{'--spine-color':spineColor(b.cls)} as React.CSSProperties}><BookOpen size={18} strokeWidth={1.3}/></div>
         <div className="book-row-text">
          <div className="book-row-title">{cleanTitle(b.name)}</div>
          <div className="book-row-sub">
           {b.cls_name}{b.h_label&&<><span>·</span>{b.h_label}</>}{b.nchar>0&&<><span>·</span>{formatWords(b.nchar)}</>}{b.formats?.length?<><span>·</span>{b.formats.map(x=>x.toUpperCase()).join(' / ')}</>:null}
          </div>
          {firstHit&&<div className="book-excerpt">
           {firstHit.reality_label&&<span className={'reality-badge '+(firstHit.reality||'')}>{firstHit.reality_label}</span>}
           <Highlight text={firstHit.text} term={committed} terms={firstHit.hl?.length?firstHit.hl:highlightTerms}/>
           {r.hits.length>1&&<span className="hit-more-count">+{r.hits.length-1} 处</span>}
          </div>}
         </div>
         {marks.mine.books[b.bid]?.like&&<Star className="row-star" size={13} fill="currentColor" aria-label="已收藏"/>}
        </div>;
       }}
      />
     </section>

     <section className="detail-pane" aria-label="书籍详情">
      <BookDetail
       shown={shown}
       detail={detail}
       committed={committed}
       highlightTerms={highlightTerms}
       hits={currentHits}
       liked={Boolean(shown&&marks.mine.books[shown.bid]?.like)}
       commentCount={shown?countComments(shown.bid):0}
       activeTags={filters.tags_inc}
       onRead={read}
       onToggleLike={toggleLike}
       onOpenComments={setCommentBook}
       onToggleTag={toggleTagFilter}
       onRevealFile={fid=>api('/api/reveal',{fid}).catch(e=>notify(e.message))}
       onMoreMenu={(e,book)=>setContext({x:Math.min(e.clientX,innerWidth-220),y:e.clientY+12,book})}
      />
     </section>
    </div>}
   </>}
  </main>

  {filterOpen&&<Filters value={filters} onChange={setFilters} stats={stats} initialTab={filterTab} onClose={()=>setFilterOpen(false)}/>}
  {settingsOpen&&<Settings library={library} theme={theme} setTheme={setTheme} initialTab={settingsTab} onSemanticChange={setSemantic} onClose={()=>setSettingsOpen(false)} onError={notify} refresh={refresh}/>}
  {commentBook&&<Comments book={commentBook} mine={marks.mine} agg={marks.agg} update={marks.update} onClose={()=>setCommentBook(null)}/>}

  {context&&<div className="context-menu" role="menu" style={{left:context.x,top:context.y}} onClick={()=>setContext(null)}>
   <button type="button" role="menuitem" onClick={()=>read(context.book)}><BookOpen size={15}/>立即阅读<kbd>↵</kbd></button>
   <button type="button" role="menuitem" onClick={()=>toggleLike(context.book)}><Star size={15}/>{marks.mine.books[context.book.bid]?.like?'取消收藏':'加入收藏'}</button>
   <button type="button" role="menuitem" onClick={()=>setCommentBook(context.book)}><MessageSquare size={15}/>笔记</button>
   <div className="menu-separator"/>
   <button type="button" role="menuitem" onClick={()=>api('/api/reveal',{bid:context.book.bid}).catch(e=>notify(e.message))}><FolderOpen size={15}/>打开所在文件夹</button>
   <button type="button" role="menuitem" onClick={()=>api('/api/open-file',{bid:context.book.bid}).catch(e=>notify(e.message))}><ArrowUpRight size={15}/>用系统应用打开</button>
  </div>}

  {fileChoice&&<div className="overlay" onMouseDown={e=>{if(e.target===e.currentTarget)setFileChoice(null);}}>
   <section className="modal file-choice" role="dialog" aria-modal="true" aria-label="选择阅读文件">
    <div className="sheet-header"><h2>选择阅读文件</h2><button type="button" className="icon-button" aria-label="关闭" onClick={()=>setFileChoice(null)}><X size={18}/></button></div>
    <div className="comment-book">{cleanTitle(fileChoice.book.name)}</div>
    <div className="file-choice-list">
     {fileChoice.files.map(f=><button type="button" key={f.id} className="file-choice-row" onClick={()=>read(fileChoice.book,f)}>
      <FileText size={19}/>
      <span><strong>{pathBasename(f.rel)}</strong><small>{f.rel.split(/[\\/]/).slice(0,-1).join(' / ')}</small></span>
      <span className="file-choice-format">{f.format.toUpperCase()}</span>
      <ArrowRight size={15}/>
     </button>)}
    </div>
   </section>
  </div>}

  {archive&&<div className="overlay" onMouseDown={e=>{if(e.target===e.currentTarget)setArchive(null);}}>
   <section className="modal archive-modal" role="dialog" aria-modal="true" aria-label="压缩包文件列表">
    <div className="sheet-header"><h2>{pathBasename(archive.file.rel)}</h2><button type="button" className="icon-button" aria-label="关闭" onClick={()=>setArchive(null)}><X size={18}/></button></div>
    <div className="archive-members">
     {archiveBusy?<div className="subtle-empty"><span className="spinner"/></div>
     :!archive.members.length?<div className="subtle-empty"><span>压缩包内没有支持的书籍文件</span></div>
     :archive.members.map(m=><button type="button" key={m.name} className="file-row" onClick={()=>readArchive(m.name)}>
      <FileText size={17}/><span>{m.name}</span><small>{formatFileSize(m.size)}</small>
     </button>)}
    </div>
   </section>
  </div>}

  {toast&&<div className="toast" role="status"><span>{toast}</span><button type="button" aria-label="关闭提示" onClick={()=>setToast('')}><X size={15}/></button></div>}
  {marks.saveState==='error'&&<button type="button" className="save-error" onClick={marks.flush}>记录未保存 · 重试</button>}
 </div>;
}

createRoot(document.getElementById('root')!).render(
 window.__QINGJIAN__?.mode==='choose'||window.__QINGJIAN__?.mode==='reader'?<Startup/>:<App/>,
);
