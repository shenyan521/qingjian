import {useEffect,useState} from 'react';
import {READER_DEFAULTS,readerSettings} from './readerDefaults';
import {ReaderPreferences} from './ReaderPreferences';
import {LibraryProgress} from './LibraryProgress';
import {saveReaderDefaults} from './readerPreferencesStore';
import {Check,CornerDownRight,Download,FolderOpen,MessageSquare,Minus,RefreshCw,Search,Sparkles,ThumbsUp,Trash2,X} from 'lucide-react';
import {api,Book,Mine,SemanticStatus,changeLibrary,cleanTitle,saveDownload,stamp} from './api';
import {
 DEFAULT_FILTERS,
 FilterTab,
 FiltersState,
 H_OPTIONS,
 SORT_OPTIONS,
 SUPPORTED_FORMATS,
 SettingsTab,
 WC_OPTIONS,
 cloneDefaultFilters,
 countBasicFilters,
 countRiskFilters,
 countTagFilters,
 isCategorySubset,
} from './searchState';

export {DEFAULT_FILTERS};

const THEME_OPTIONS:[string,string][]=[
 ['light','浅色'],
 ['dark','深色'],
 ['sp','暖色'],
 ['system','跟随系统'],
];

export function Filters({
 value,
 onChange,
 stats,
 onClose,
 initialTab='basic',
}:{
 value:FiltersState;
 onChange:(v:FiltersState)=>void;
 stats:any;
 onClose:()=>void;
 initialTab?:FilterTab;
}){
 const [tab,setTab]=useState<FilterTab>(initialTab);
 const [tagsData,setTagsData]=useState<{tags:[string,number][];xps:[string,number][]}>({tags:[],xps:[]});
 const [riskGroups,setRiskGroups]=useState<{id:string;label:string;severity:string}[]>([]);
 const [tagTab,setTagTab]=useState<'tags'|'xps'>('tags');
 const [tagSearch,setTagSearch]=useState('');
 const [tagLimit,setTagLimit]=useState(48);

 useEffect(()=>{setTab(initialTab);},[initialTab]);

 useEffect(()=>{
  api<any>('/api/tags').then(d=>setTagsData({tags:d.tags||[],xps:d.xps||[]})).catch(()=>{});
  api<any>('/api/conflicts').then(d=>setRiskGroups(d.groups||[])).catch(()=>{});
 },[]);

 function set<K extends keyof FiltersState>(key:K,next:FiltersState[K]){
  onChange({...value,[key]:next});
 }

 const allCls=Object.keys(stats?.cls_counts||{});
 const basicCount=countBasicFilters(value,allCls);
 const riskCount=countRiskFilters(value);
 const tagCount=countTagFilters(value);

 function toggleCls(key:string){
  const cur=value.cls.length?value.cls:allCls;
  const next=cur.includes(key)?cur.filter(x=>x!==key):[...cur,key];
  set('cls',next);
 }

 function toggleGroup(gid:string){
  const cur=value.blocked_groups;
  set('blocked_groups',cur.includes(gid)?cur.filter(x=>x!==gid):[...cur,gid]);
 }

 function toggleIncludeTag(tag:string){
  const inc=value.tags_inc;
  const exc=value.tags_exc;
  if(inc.includes(tag)){
   onChange({...value,tags_inc:inc.filter(x=>x!==tag)});
  }else{
   onChange({...value,tags_inc:[...inc,tag],tags_exc:exc.filter(x=>x!==tag)});
  }
 }

 function toggleExcludeTag(tag:string){
  const inc=value.tags_inc;
  const exc=value.tags_exc;
  if(exc.includes(tag)){
   onChange({...value,tags_exc:exc.filter(x=>x!==tag)});
  }else{
   onChange({...value,tags_exc:[...exc,tag],tags_inc:inc.filter(x=>x!==tag)});
  }
 }

 function removeTag(tag:string){
  onChange({
   ...value,
   tags_inc:value.tags_inc.filter(x=>x!==tag),
   tags_exc:value.tags_exc.filter(x=>x!==tag),
  });
 }

 const activeList=(tagTab==='tags'?tagsData.tags:tagsData.xps).filter(
  ([name])=>!tagSearch.trim()||name.toLowerCase().includes(tagSearch.trim().toLowerCase()),
 );
 const incList=value.tags_inc;
 const excList=value.tags_exc;

 const tabs:{id:FilterTab;label:string;count:number}[]=[
  {id:'basic',label:'基础',count:basicCount},
  {id:'risk',label:'排雷',count:riskCount},
  {id:'tags',label:'标签',count:tagCount},
 ];

 return <div className="overlay" onMouseDown={e=>{if(e.target===e.currentTarget)onClose();}}>
  <section className="filter-sheet" role="dialog" aria-modal="true" aria-label="筛选条件" data-testid="filter-drawer" data-tab={tab}>
   <div className="sheet-header">
    <h2>筛选</h2>
    <button type="button" className="text-button" data-testid="filters-reset" onClick={()=>onChange(cloneDefaultFilters(allCls))}>重置全部</button>
    <button type="button" className="icon-button" aria-label="关闭筛选" onClick={onClose}><X size={18}/></button>
   </div>

   <div className="drawer-tabs" role="tablist" aria-label="筛选分类">
    {tabs.map(item=><button
     type="button"
     key={item.id}
     role="tab"
     aria-selected={tab===item.id}
     data-testid={`filter-tab-${item.id}`}
     className={tab===item.id?'active':''}
     onClick={()=>setTab(item.id)}
    >
     <span>{item.label}</span>
     {item.count>0&&<small>{item.count}</small>}
    </button>)}
   </div>

   <div className="sheet-scroll">
    {tab==='basic'&&<>
     {allCls.length>0&&<>
      <div className="section-row">
       <span className="section-label">目录分类</span>
       {isCategorySubset(value,allCls)&&<button type="button" className="text-button" onClick={()=>set('cls',[...allCls])}>全选</button>}
      </div>
      <div className="choice-grid">
       {Object.entries(stats?.cls_counts||{}).map(([key,v]:[string,any])=>{
        const chosen=!value.cls.length||value.cls.includes(key);
        return <button type="button" key={key} aria-pressed={chosen} className={'choice '+(chosen?'chosen':'')} onClick={()=>toggleCls(key)}>
         <span>{v.name}</span>{chosen&&<Check size={13}/>}
        </button>;
       })}
      </div>
     </>}

     <div className="filter-fields">
      <label>内容
       <select value={value.h} onChange={e=>set('h',e.target.value)}>
        {H_OPTIONS.map(([v,t])=><option key={v} value={v}>{t}</option>)}
       </select>
      </label>
      <label>字数
       <select value={value.wc} onChange={e=>set('wc',e.target.value)}>
        {WC_OPTIONS.map(([v,t])=><option key={v} value={v}>{t}</option>)}
       </select>
      </label>
      <label>格式
       <select value={value.format} onChange={e=>set('format',e.target.value)}>
        <option value="">全部</option>
        {SUPPORTED_FORMATS.map(x=><option key={x} value={x}>{x.toUpperCase()}</option>)}
       </select>
      </label>
      <label>排序
       <select value={value.sort} onChange={e=>set('sort',e.target.value as FiltersState['sort'])}>
        {SORT_OPTIONS.map(o=><option key={o.value} value={o.value}>{o.label}</option>)}
       </select>
      </label>
     </div>

     <label className="path-filter">路径包含
      <input value={value.path} onChange={e=>set('path',e.target.value)} placeholder="文件夹或文件名关键词"/>
     </label>
    </>}

    {tab==='risk'&&<>
     <div className="section-row">
      <span className="section-label">屏蔽真实剧情元素</span>
      {riskCount>0&&<button type="button" className="text-button" onClick={()=>set('blocked_groups',[])}>清空</button>}
     </div>
     {riskGroups.length>0?<div className="choice-grid conflict-grid" data-testid="risk-grid">
      {riskGroups.map(g=>{
       const blocked=value.blocked_groups.includes(g.id);
       return <button
        type="button"
        key={g.id}
        aria-pressed={blocked}
        data-testid={`risk-${g.id}`}
        className={'choice '+(blocked?'blocked':'')}
        onClick={()=>toggleGroup(g.id)}
       >
        <span>{g.label}</span>{blocked&&<X size={13}/>}
       </button>;
      })}
     </div>:<div className="subtle-empty"><span>暂无可用排雷组</span></div>}
    </>}

    {tab==='tags'&&<>
     {(tagsData.tags.length>0||tagsData.xps.length>0)?<>
      <div className="tag-tabs" role="tablist" aria-label="标签类型">
       <button type="button" role="tab" aria-selected={tagTab==='tags'} className={tagTab==='tags'?'active':''} onClick={()=>{setTagTab('tags');setTagLimit(48);}}>标签 · {tagsData.tags.length}</button>
       <button type="button" role="tab" aria-selected={tagTab==='xps'} className={tagTab==='xps'?'active':''} onClick={()=>{setTagTab('xps');setTagLimit(48);}}>XP · {tagsData.xps.length}</button>
      </div>

      {(incList.length>0||excList.length>0)&&<div className="selected-tags" data-testid="selected-tags">
       {incList.map(t=><button type="button" key={'inc:'+t} aria-label={`移除包含标签 ${t}`} onClick={()=>removeTag(t)}>+{t} <X size={11}/></button>)}
       {excList.map(t=><button type="button" key={'exc:'+t} className="excluded" aria-label={`移除排除标签 ${t}`} onClick={()=>removeTag(t)}>-{t} <X size={11}/></button>)}
      </div>}

      <div className="mini-search">
       <Search size={13} aria-hidden="true"/>
       <input value={tagSearch} onChange={e=>setTagSearch(e.target.value)} placeholder="筛选标签…" aria-label="筛选标签"/>
       {tagSearch&&<button type="button" className="icon-button small" aria-label="清空标签筛选" onClick={()=>setTagSearch('')}><X size={12}/></button>}
      </div>

      <div className="tag-choices" data-testid="tag-choices">
       {activeList.slice(0,tagLimit).map(([name,cnt])=>{
        const included=incList.includes(name);
        const excluded=excList.includes(name);
        return <div key={name} className={'tag-choice-row'+(included?' included':excluded?' excluded':'')}>
         <button
          type="button"
          className="tag-choice-main"
          aria-pressed={included}
          aria-label={`包含标签 ${name}`}
          onClick={()=>toggleIncludeTag(name)}
         >
          <span className="tag-name">{included?'+ ':excluded?'- ':''}{name}</span>
          <span className="tag-count">{cnt}</span>
         </button>
         <button
          type="button"
          className={'tag-exclude-btn'+(excluded?' active':'')}
          aria-pressed={excluded}
          aria-label={`排除标签 ${name}`}
          title={`排除 ${name}`}
          onClick={()=>toggleExcludeTag(name)}
         ><Minus size={11}/></button>
        </div>;
       })}
      </div>
      {activeList.length>tagLimit&&<button type="button" className="text-button more" onClick={()=>setTagLimit(v=>v+60)}>展开更多</button>}
     </>:<div className="subtle-empty"><span>当前书库未加载标签目录</span></div>}
    </>}
   </div>

   <div className="sheet-footer"><button type="button" className="primary" onClick={onClose}>完成</button></div>
  </section>
 </div>;
}

export function Comments({book,mine,agg,update,onClose}:{book:Book;mine:Mine;agg:any;update:(fn:(m:Mine)=>void)=>void;onClose:()=>void}){
 const key='qingjian.draft.'+book.bid;
 const [draft,setDraft]=useState(()=>localStorage.getItem(key)||'');
 const [reply,setReply]=useState('');
 const [replyText,setReplyText]=useState('');
 const [sort,setSort]=useState('new');

 const comments=new Map<string,any>();
 for(const c of agg.books?.[book.bid]?.comments||[])comments.set(c.cid,c);
 for(const c of mine.comments.filter(c=>c.bid===book.bid))comments.set(c.cid,{...comments.get(c.cid),...c,mine:true});
 const list=[...comments.values()];
 if(sort==='old')list.sort((a,b)=>(a.ts||'').localeCompare(b.ts||''));
 else if(sort==='likes')list.sort((a,b)=>(b.likes||0)-(a.likes||0));
 else if(sort==='replies')list.sort((a,b)=>(b.replies?.length||0)-(a.replies?.length||0));
 else list.sort((a,b)=>(b.ts||'').localeCompare(a.ts||''));

 function post(){
  if(!draft.trim())return;
  update(m=>{m.comments.push({cid:'c'+crypto.randomUUID().replaceAll('-',''),bid:book.bid,name:book.name,uid:m.uid,nick:m.nick||'匿名',text:draft.trim(),ts:stamp()});});
  setDraft('');localStorage.removeItem(key);
 }

 return <div className="overlay" onMouseDown={e=>{if(e.target===e.currentTarget)onClose();}}>
  <section className="modal comments-modal" role="dialog" aria-modal="true" aria-label="笔记与评论" data-testid="comments-modal">
   <div className="sheet-header">
    <h2>笔记与评论</h2>
    <select className="plain-select" aria-label="笔记排序" value={sort} onChange={e=>setSort(e.target.value)}>
     <option value="new">最新</option><option value="old">最早</option><option value="likes">最多赞</option><option value="replies">最多回复</option>
    </select>
    <button type="button" className="icon-button" aria-label="关闭笔记" onClick={onClose}><X size={18}/></button>
   </div>
   <div className="comment-book">{cleanTitle(book.name)}</div>
   <div className="comment-list">
    {!list.length&&<div className="subtle-empty"><MessageSquare size={26}/><span>还没有笔记</span></div>}
    {list.map(c=>{
     const replies=new Map<string,any>();
     for(const r of c.replies||[])replies.set(r.rid,r);
     for(const r of mine.replies.filter(r=>r.cid===c.cid))replies.set(r.rid,r);
     return <article className="comment" key={c.cid}>
      <div className="comment-meta">
       <strong>{c.nick||'匿名'}</strong><time>{c.ts}</time>
       {c.mine&&<button type="button" className="icon-button small" aria-label="删除笔记" title="删除" onClick={()=>update(m=>{m.comments=m.comments.filter(x=>x.cid!==c.cid);m.replies=m.replies.filter(x=>x.cid!==c.cid);})}><Trash2 size={13}/></button>}
      </div>
      <p>{c.text}</p>
      <div className="comment-actions">
       <button type="button" className={mine.liked.includes(c.cid)?'active':''} onClick={()=>update(m=>{m.liked=m.liked.includes(c.cid)?m.liked.filter(x=>x!==c.cid):[...m.liked,c.cid];})}><ThumbsUp size={13}/>{(c.likes||0)+(mine.liked.includes(c.cid)?1:0)||''}</button>
       <button type="button" onClick={()=>setReply(reply===c.cid?'':c.cid)}>回复</button>
      </div>
      {[...replies.values()].map(r=><div className="reply" key={r.rid}><CornerDownRight size={13}/><div><strong>{r.nick||'匿名'}</strong><p>{r.text}</p></div></div>)}
      {reply===c.cid&&<form className="reply-input" onSubmit={e=>{e.preventDefault();if(!replyText.trim())return;update(m=>{m.replies.push({rid:'r'+crypto.randomUUID().replaceAll('-',''),cid:c.cid,bid:book.bid,name:book.name,uid:m.uid,nick:m.nick||'匿名',text:replyText,ts:stamp()});});setReplyText('');setReply('');}}>
       <input autoFocus placeholder="回复" value={replyText} onChange={e=>setReplyText(e.target.value)}/>
       <button type="submit" className="primary small">发送</button>
      </form>}
     </article>;
    })}
   </div>
   <div className="comment-compose">
    <input className="nickname" aria-label="昵称" value={mine.nick} onChange={e=>update(m=>{m.nick=e.target.value;})} placeholder="昵称" maxLength={20}/>
    <textarea aria-label="阅读笔记内容" placeholder="写下你的阅读笔记" value={draft} onChange={e=>{setDraft(e.target.value);localStorage.setItem(key,e.target.value);}}/>
    <div><button type="button" className="primary" disabled={!draft.trim()} onClick={post}>保存</button></div>
   </div>
  </section>
 </div>;
}

export function Settings({
 library,
 theme,
 setTheme,
 onClose,
 onError,
 refresh,
 initialTab='general',
 onSemanticChange,
}:{
 library:any;
 theme:string;
 setTheme:(v:string)=>void;
 onClose:()=>void;
 onError:(v:string)=>void;
 refresh:()=>void;
 initialTab?:SettingsTab;
 onSemanticChange?:(status:SemanticStatus)=>void;
}){
 const [tab,setTab]=useState<SettingsTab>(initialTab);
 const [showErrors,setShowErrors]=useState(false);
 const [reading,setReading]=useState<any>(READER_DEFAULTS);
 const [syncing,setSyncing]=useState(false);
 const [semBusy,setSemBusy]=useState(false);
 const [semStatus,setSemStatus]=useState<SemanticStatus|null>(library?.semantic||null);

 useEffect(()=>{setTab(initialTab);},[initialTab]);

 useEffect(()=>{
  api('/api/settings').then(s=>setReading(readerSettings(s.reader))).catch(e=>onError(e.message));
  api<SemanticStatus>('/api/semantic/status').then(st=>{setSemStatus(st);onSemanticChange?.(st);}).catch(()=>{});
 },[]);

 function setReader(value:typeof READER_DEFAULTS){
  setReading(value);
  saveReaderDefaults(value).catch(e=>onError(e.message));
 }

 async function runSync(){
  setSyncing(true);
  try{await api('/api/scan',{});await refresh();}
  catch(e:any){onError(e.message);}
  finally{setSyncing(false);}
 }

 async function runSemanticBuild(){
  setSemBusy(true);
  try{
   const st=await api<SemanticStatus>('/api/semantic/build',{});
   setSemStatus(st);
   onSemanticChange?.(st);
   await refresh();
  }catch(e:any){onError(e.message);}
  finally{setSemBusy(false);}
 }

 async function runSemanticUnload(){
  setSemBusy(true);
  try{
   const st=await api<SemanticStatus>('/api/semantic/unload',{});
   setSemStatus(st);
   onSemanticChange?.(st);
  }catch(e:any){onError(e.message);}
  finally{setSemBusy(false);}
 }

 const sem=semStatus||library?.semantic;
 const indexState=library?.scanning?'扫描中':library?.body_ready?'已就绪':'初始化中';
 const indexTone=library?.scanning?'warn':library?.body_ready?'ok':'muted';
 const semBadge=!sem?.available?'未配置':sem.loaded?`运行中 · ${sem.idle_unload_secs}s 自动释放`:'待机 · 0 MB';
 const semTone=!sem?.available?'muted':sem.loaded?'ok':'info';
 const failCount=library?.errors||library?.failures?.length||0;

 const tabs:{id:SettingsTab;label:string}[]=[
  {id:'general',label:'外观与阅读'},
  {id:'library',label:'书库与语义'},
  {id:'data',label:'个人数据'},
 ];

 return <div className="overlay" onMouseDown={e=>{if(e.target===e.currentTarget)onClose();}}>
  <section className="modal settings-modal" role="dialog" aria-modal="true" aria-label="设置" data-testid="settings-modal" data-tab={tab}>
   <div className="sheet-header">
    <h2>设置</h2>
    <button type="button" className="icon-button" aria-label="关闭设置" onClick={onClose}><X size={18}/></button>
   </div>

   <div className="drawer-tabs" role="tablist" aria-label="设置分类">
    {tabs.map(item=><button
     type="button"
     key={item.id}
     role="tab"
     aria-selected={tab===item.id}
     data-testid={`settings-tab-${item.id}`}
     className={tab===item.id?'active':''}
     onClick={()=>setTab(item.id)}
    >{item.label}</button>)}
   </div>

   <div className="settings-body">
    {tab==='general'&&<>
     <div className="section-label first">主题外观</div>
     <div className="preference-segments" role="group" aria-label="主题外观" data-testid="theme-selector">
      {THEME_OPTIONS.map(([value,label])=><button
       type="button"
       key={value}
       aria-pressed={theme===value}
       className={theme===value?'selected':''}
       onClick={()=>setTheme(value)}
      >{label}</button>)}
     </div>

     <div className="section-label">阅读器默认设置</div>
     <ReaderPreferences value={reading} onChange={setReader}/>
    </>}

    {tab==='library'&&<>
     <div className="settings-card" data-testid="library-status-card">
      <div className="settings-card-head">
       <strong>书库索引</strong>
       <span className={`status-pill ${indexTone}`}>{indexState}</span>
      </div>
      <LibraryProgress library={library}/>
      <div className="folder-path">{library?.root}</div>
      <div className="metric-grid">
       <div className="metric-tile"><span>书籍文件</span><strong>{(library?.files||0).toLocaleString()}</strong></div>
       <div className="metric-tile">
        <span>上次校验</span>
        <strong>{library?.last_sync?`${Math.round(library.last_sync.elapsed_ms)} ms`:'—'}</strong>
       </div>
       <button type="button" className="metric-tile clickable" onClick={()=>setShowErrors(v=>!v)}>
        <span>读取失败</span>
        <strong className={failCount?'neg':''}>{failCount}</strong>
       </button>
      </div>
      {library?.last_sync&&<div className="metric-foot">
       重扫 {library.last_sync.rescanned} · 拦截假改 {library.last_sync.false_modified} · 重命名 {library.last_sync.renamed}
      </div>}
      {showErrors&&<div className="failures">
       {library?.failures?.length?library.failures.map((f:any)=><div key={f.id}><span>{f.rel}</span><small>{f.error}</small></div>):<div><span>无失败记录</span></div>}
      </div>}
      <div className="button-row">
       <button type="button" className="secondary" onClick={()=>changeLibrary().catch(e=>onError(e.message))}><FolderOpen size={14}/>选择书库</button>
       <button type="button" className="secondary" disabled={syncing} onClick={runSync}><RefreshCw size={14}/>{syncing?'检测中…':'增量检测'}</button>
       <button type="button" className="secondary" onClick={()=>api('/api/reveal',{}).catch(e=>onError(e.message))}><FolderOpen size={14}/>打开目录</button>
      </div>
     </div>

     <div className="settings-card" data-testid="semantic-status-card">
      <div className="settings-card-head">
       <strong>轻量语义引擎</strong>
       <span className={`status-pill ${semTone}`} data-testid="semantic-state-pill">{semBadge}</span>
      </div>
      {sem?.model_name&&<div className="folder-path">{sem.model_name}</div>}
      <div className="metric-grid">
       <div className="metric-tile"><span>向量书籍</span><strong>{(sem?.indexed_books||0).toLocaleString()}</strong></div>
       <div className="metric-tile"><span>采样段落</span><strong>{(sem?.indexed_samples||0).toLocaleString()}</strong></div>
       <div className="metric-tile"><span>缓存体积</span><strong>{sem?.disk_bytes?`${(sem.disk_bytes/1048576).toFixed(1)} MB`:'未生成'}</strong></div>
      </div>
      <div className="button-row">
       <button type="button" className="secondary" data-testid="semantic-build" disabled={semBusy||!sem?.available} onClick={runSemanticBuild}><Sparkles size={14}/>{semBusy?'处理中…':'构建/更新缓存'}</button>
       <button type="button" className="secondary" data-testid="semantic-unload" disabled={semBusy||!sem?.loaded} onClick={runSemanticUnload}>释放内存</button>
      </div>
     </div>
    </>}

    {tab==='data'&&<>
     <div className="settings-card">
      <div className="settings-card-head"><strong>个人记录与笔记</strong></div>
      <div className="folder-path">{library?.profile}</div>
      <div className="button-row">
       <button type="button" className="secondary" onClick={()=>api('/api/marks').then(d=>saveDownload('青简个人记录.json',JSON.stringify(d.mine,null,2))).catch(e=>onError(e.message))}><Download size={14}/>导出记录</button>
       <button type="button" className="secondary" onClick={()=>api('/api/reveal',{target:'profile'}).catch(e=>onError(e.message))}><FolderOpen size={14}/>打开位置</button>
      </div>
     </div>
     <div className="about-compact">
      <strong>青简 2.1.0</strong>
      <span>Rust 精准抗吐槽引擎 · 按需 INT8 轻量语义 · 语阅阅读器</span>
     </div>
    </>}
   </div>
  </section>
 </div>;
}
