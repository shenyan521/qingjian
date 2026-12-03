import {useEffect,useRef,useState} from 'react';
import {ArrowLeft,ChevronLeft,ChevronRight,List,Settings2,Bookmark,Search,X,Maximize,Minimize} from 'lucide-react';
import {api,resource,origin,readingMode,Book,BookFile,cleanTitle} from './api';
import {ReaderSettings,READER_DEFAULTS,readerSettings} from './readerDefaults';
import {ReaderPreferences} from './ReaderPreferences';
import {saveReaderDefaults,flushReaderDefaults} from './readerPreferencesStore';
import {saveReadingProgress,flushReadingProgress,readingProgress} from './readingProgressStore';
import {PdfReader,PdfReaderHandle,PdfFindState,PdfLocation,PdfOutline} from './PdfReader';
import {sectionDestination} from './readerNavigation.mjs';

type Document={fid:number;bid:string;kind:string;title:string;sections:{title:string;chars:number}[];progress:any};
type SearchHit={section:number;occurrence:number;title:string;text:string;query?:string};
type Place={edge?:'start'|'end';carry?:number;page?:number;anchor?:any;progress?:number;element?:string;find?:{query:string;index:number}};
type Live={doc:Document|null;section:number;page:number;pages:number;scroll:number;settings:ReaderSettings;bookmarks:any[];scope:'global'|'book';anchor:any;pdfLocation?:PdfLocation};

export function Reader({book,file,onClose,onError,query=''}:{book:Book;file:BookFile;onClose:()=>void;onError:(s:string)=>void;query?:string}){
 const [doc,setDoc]=useState<Document|null>(null),[section,setSection]=useState(0),[page,setPage]=useState(0),[pages,setPages]=useState(1);
 const [toc,setToc]=useState(false),[preferences,setPreferences]=useState(false),[search,setSearch]=useState(false),[term,setTerm]=useState(query);
 const [loading,setLoading]=useState(true),[readError,setReadError]=useState(''),[reload,setReload]=useState(0);
 const [settings,setSettings]=useState<ReaderSettings>(READER_DEFAULTS),[bookmarks,setBookmarks]=useState<any[]>([]),[scope,setScope]=useState<'global'|'book'>('global');
 const [encoding,setEncoding]=useState(()=>readingMode?'':localStorage.getItem('qingjian.encoding.'+file.bid)||localStorage.getItem('qingjian.encoding.'+file.id)||'');
 const [clock,setClock]=useState(new Date()),[fullscreen,setFullscreen]=useState(false),[scroll,setScroll]=useState(0);
 const [hits,setHits]=useState<SearchHit[]>([]),[hitTotal,setHitTotal]=useState(0),[hitOffset,setHitOffset]=useState(0),[activeHit,setActiveHit]=useState(-1),[hitQuery,setHitQuery]=useState(''),[searchBusy,setSearchBusy]=useState(false);
 const [pdfFind,setPdfFind]=useState<PdfFindState>({current:0,total:0,pending:false}),[outline,setOutline]=useState<PdfOutline[]>([]);
 const frame=useRef<HTMLIFrameElement>(null),pdf=useRef<PdfReaderHandle>(null),saveTimer=useRef<ReturnType<typeof setTimeout>|null>(null);
 const loaded=useRef(false),pending=useRef<Place|null>(null),requestId=useRef(0),searchRequest=useRef(0),searchAbort=useRef<AbortController|null>(null),scopeRequest=useRef(0),pageTimer=useRef<ReturnType<typeof setTimeout>|null>(null);
 const live=useRef<Live>({doc:null,section:0,page:0,pages:1,scroll:0,settings:READER_DEFAULTS,bookmarks:[],scope:'global',anchor:null});
 const actions=useRef({message:(_:any)=>{},key:(_:string,_shift=false,_ctrl=false)=>{},persist:(_keepalive=false)=>{}});
 const isPdf=doc?.kind==='pdf';
 function command(command:string,value?:unknown){frame.current?.contentWindow?.postMessage({command,value},'*');}
 function configureNeighbors(){
  const s=live.current,d=s.doc;if(!d||d.kind==='pdf')return;
  const preview=(index:number)=>index>=0&&index<d.sections.length?resource(`/reader/${file.id}/${index}?yy-preview=1${encoding?'&encoding='+encodeURIComponent(encoding):''}`):null;
  command('neighbors',{previous:preview(s.section-1),next:preview(s.section+1)});
 }
 function updatePage(next:number,count?:number){live.current.page=next;setPage(next);if(count){live.current.pages=count;setPages(count);}}
 function percent(){
  const s=live.current,d=s.doc;if(!d)return 0;
  if(d.kind==='pdf')return Math.round(100*(s.page+1)/Math.max(1,s.pages));
  const within=s.settings.mode==='scrolled'?s.scroll:(s.page+1)/Math.max(1,s.pages),total=d.sections.reduce((n,c)=>n+c.chars,0),before=d.sections.slice(0,s.section).reduce((n,c)=>n+c.chars,0);
  return Math.round(100*(total?(before+(d.sections[s.section]?.chars||0)*within)/total:(s.section+within)/Math.max(1,d.sections.length)));
 }
 function persist(keepalive=false){
  const s=live.current,d=s.doc;if(!d||!loaded.current)return;
  saveReadingProgress(d.bid,{fid:file.id,section:s.section,page:s.page,anchor:s.anchor,scrollProgress:s.scroll,pdfLocation:s.pdfLocation,
   settings:s.settings,useBookSettings:s.scope==='book',encoding,bookmarks:s.bookmarks,name:book.name,percent:percent()},keepalive).catch(e=>{if(!keepalive)onError(e.message);});
 }
 function schedule(){if(saveTimer.current)clearTimeout(saveTimer.current);saveTimer.current=setTimeout(()=>persist(),400);}
 function close(){persist();if(fullscreen)toggleFullscreen(false);onClose();}
 function fail(message:string){loaded.current=false;setLoading(false);setReadError(message);onError(message);}
 function finishLoading(){if(pageTimer.current)clearTimeout(pageTimer.current);loaded.current=true;setLoading(false);}
 useEffect(()=>{
  const id=++requestId.current,c=new AbortController();setLoading(true);setReadError('');setDoc(null);loaded.current=false;setOutline([]);
  const timer=setTimeout(()=>{if(id===requestId.current){requestId.current++;c.abort();fail('读取文件超时，请重试。');}},60_000);
  (async()=>{
   await flushReadingProgress().catch(e=>onError(e.message));
   await flushReaderDefaults().catch(e=>onError(e.message));
   const [d,global]=await Promise.all([api<Document>(`/api/reader?fid=${file.id}${encoding?'&encoding='+encodeURIComponent(encoding):''}`,undefined,c.signal),api('/api/settings',undefined,c.signal)]);
   if(id!==requestId.current)return;
   const progress=readingProgress(d.bid,d.progress||{}),chosen=progress.useBookSettings?readerSettings(progress.settings):readerSettings(global.reader);
   const index=Math.max(0,Math.min(progress.section||0,Math.max(0,d.sections.length-1))),selectedScope=progress.useBookSettings?'book':'global';
   pending.current={page:progress.page||0,anchor:progress.anchor,progress:progress.scrollProgress||0};
   live.current={doc:d,section:index,page:progress.page||0,pages:1,scroll:progress.scrollProgress||0,settings:chosen,bookmarks:progress.bookmarks||[],scope:selectedScope,anchor:progress.anchor||null,pdfLocation:progress.pdfLocation};
   setSettings(chosen);setScope(selectedScope);setBookmarks(progress.bookmarks||[]);setSection(index);setPage(progress.page||0);setScroll(progress.scrollProgress||0);setDoc(d);
  })().catch(e=>{if(id===requestId.current&&e.name!=='AbortError')fail(e.message);}).finally(()=>clearTimeout(timer));
  return()=>{requestId.current++;clearTimeout(timer);c.abort();if(saveTimer.current)clearTimeout(saveTimer.current);};
 },[file.id,encoding,reload]);
 useEffect(()=>{
  if(!doc||loaded.current||readError)return;
  pageTimer.current=setTimeout(()=>fail('书页排版超时，请重试。'),60_000);
  return()=>{if(pageTimer.current)clearTimeout(pageTimer.current);};
 },[doc,section,reload,readError]);
 function placeHere(place:Place){
  if(place.find)command('find',place.find);
  else if(place.element)command('element',place.element);
  else if(place.edge)command('edge',place.carry==null?place.edge:{edge:place.edge,carry:place.carry});
  else if(place.anchor?.v===2)command('anchor',place.anchor);
  else if(live.current.settings.mode==='scrolled')command('scroll-progress',place.progress||0);
  else command('page',place.page||0);
 }
 function goSection(index:number,place:Place={edge:'start'}){
  const d=live.current.doc;if(!d||index<0||index>=d.sections.length)return;
  if(index===live.current.section&&loaded.current){placeHere(place);setToc(false);return;}
  persist();loaded.current=false;pending.current=place;
  live.current.section=index;live.current.page=place.page||0;live.current.scroll=0;live.current.anchor=null;
  setSection(index);setPage(place.page||0);setScroll(0);setLoading(place.carry==null);setReadError('');setToc(false);
 }
 function turn(direction:number){if(!loaded.current)return;if(live.current.doc?.kind==='pdf')pdf.current?.turn(direction);else command('turn',direction);}
 async function toggleFullscreen(next=!fullscreen){
  try{const bridge=(window as any).__TAURI_INTERNALS__;if(bridge)await bridge.invoke('set_reader_fullscreen',{fullscreen:next});else if(next)await document.documentElement.requestFullscreen();else if(document.fullscreenElement)await document.exitFullscreen();setFullscreen(next);}catch(e:any){onError(e.message);}
 }
 function closeSearch(){setSearch(false);command('hits','');pdf.current?.find('');}
 function key(key:string,shift=false,ctrl=false){
  if(key==='Escape'){if(fullscreen){toggleFullscreen(false);return;}if(preferences){setPreferences(false);return;}if(search){closeSearch();return;}if(toc){setToc(false);return;}close();return;}
  if(key==='F11'){toggleFullscreen();return;}
  if(ctrl&&key.toLowerCase()==='f'){setSearch(true);setToc(false);return;}
  if(ctrl&&key.toLowerCase()==='j'){setToc(v=>!v);setSearch(false);return;}
  if(!live.current.settings.keyboardPaging)return;
  if(['ArrowLeft','PageUp'].includes(key)||(key===' '&&shift))turn(-1);
  else if(['ArrowRight','PageDown',' '].includes(key))turn(1);
  else if(key==='Home'){if(isPdf)pdf.current?.goToPage(0);else command('edge','start');}
  else if(key==='End'){if(isPdf)pdf.current?.goToPage(live.current.pages-1);else command('edge','end');}
 }
 function onMessage(message:any){
  if(message.section!=null&&message.section!==live.current.section)return;
  if(message.type==='error'){fail(message.message||'书页排版失败，请重试。');}
  else if(message.type==='ready'){
   updatePage(live.current.page,message.pageCount||1);command('settings',live.current.settings);configureNeighbors();
   const place=pending.current||{page:0};pending.current=null;placeHere(place);
   if(search&&term&&!place.find)command('hits',term);
  }else if(['page','position','scroll','layout','placed'].includes(message.type)){
   if(message.page!=null)updatePage(message.page,message.pageCount);else if(message.pageCount){live.current.pages=message.pageCount;setPages(message.pageCount);}
   if(message.anchor)live.current.anchor=message.anchor;
   if(message.progress!=null){live.current.scroll=message.progress;setScroll(message.progress);}
   if(message.type==='placed')finishLoading();
   if(loaded.current)schedule();
  }else if(message.type==='boundary'){
   if(!message.manual&&!live.current.settings.autoNextChapter)return;
   const destination=sectionDestination(live.current.section,live.current.doc?.sections.length||0,message.edge==='start'?-1:1);
   if(destination)goSection(destination.section,{edge:destination.edge});
  }else if(message.type==='continuousEdge'){
   const s=live.current;if(!loaded.current||s.settings.mode!=='scrolled'||s.settings.scrollChapters!=='continuous')return;
   const destination=sectionDestination(s.section,s.doc?.sections.length||0,message.deltaY<0?-1:1);
   if(destination)goSection(destination.section,{edge:destination.edge,carry:Math.max(0,Number(message.offset)||0)});
  }else if(message.type==='navigate')goSection(message.targetSection,{element:message.element,edge:message.element?undefined:'start'});
  else if(message.type==='tap'&&live.current.settings.clickToTurn&&!message.link&&!message.mark){if(message.x<message.width*.25)turn(-1);else if(message.x>message.width*.75)turn(1);}
  else if(message.type==='key')key(message.key,message.shift,message.ctrl);
 }
 actions.current={message:onMessage,key,persist};
 useEffect(()=>{
  const listener=(event:MessageEvent)=>{if(event.origin===origin&&event.source===frame.current?.contentWindow&&event.data?.qingjian)actions.current.message(event.data.qingjian);};
  const keyboard=(event:KeyboardEvent)=>{
   const command=event.key==='Escape'||event.key==='F11'||((event.ctrlKey||event.metaKey)&&['f','j'].includes(event.key.toLowerCase()));
   const editable=(event.target as HTMLElement).matches('input,select,textarea,[contenteditable=true]');
   if(editable&&!command)return;
   if(command||(live.current.settings.keyboardPaging&&['ArrowLeft','ArrowRight','PageUp','PageDown','Home','End',' '].includes(event.key))){event.preventDefault();actions.current.key(event.key,event.shiftKey,event.ctrlKey||event.metaKey);}
  };
  const leaving=()=>actions.current.persist(true),hidden=()=>{if(document.visibilityState==='hidden')leaving();},full=()=>setFullscreen(Boolean(document.fullscreenElement));
  const nativeClosing=()=>actions.current.persist();
  window.addEventListener('qingjian-save-position',nativeClosing);
  window.addEventListener('message',listener);window.addEventListener('keydown',keyboard);window.addEventListener('pagehide',leaving);window.addEventListener('beforeunload',leaving);document.addEventListener('visibilitychange',hidden);document.addEventListener('fullscreenchange',full);
  return()=>{actions.current.persist();window.removeEventListener('qingjian-save-position',nativeClosing);window.removeEventListener('message',listener);window.removeEventListener('keydown',keyboard);window.removeEventListener('pagehide',leaving);window.removeEventListener('beforeunload',leaving);document.removeEventListener('visibilitychange',hidden);document.removeEventListener('fullscreenchange',full);searchAbort.current?.abort();};
 },[]);
 useEffect(()=>{if(!settings.showClock)return;const timer=setInterval(()=>setClock(new Date()),1000);return()=>clearInterval(timer);},[settings.showClock]);
 function changeSettings(value:ReaderSettings){live.current.settings=value;setSettings(value);if(loaded.current&&!isPdf)command('settings',value);if(live.current.scope==='global')saveReaderDefaults(value).catch(e=>onError(e.message));schedule();}
 async function changeScope(value:'global'|'book'){
  const id=++scopeRequest.current;live.current.scope=value;setScope(value);
  if(value==='global'){try{await flushReaderDefaults();const global=await api('/api/settings');if(id!==scopeRequest.current)return;const next=readerSettings(global.reader);live.current.settings=next;setSettings(next);command('settings',next);}catch(e:any){onError(e.message);}}
  schedule();
 }
 const bookmarkIndex=bookmarks.findIndex(b=>{
  if(isPdf)return b.page===page;
  if(b.section!==section)return false;
  if(settings.mode==='scrolled'&&b.anchor?.v===2&&live.current.anchor?.v===2)return b.anchor.s===live.current.anchor.s&&Math.abs(b.anchor.offset-live.current.anchor.offset)<40;
  return b.page===page;
 });
 function removeBookmark(index:number){const next=live.current.bookmarks.filter((_,i)=>i!==index);live.current.bookmarks=next;setBookmarks(next);persist();}
 function bookmark(){if(bookmarkIndex>=0){removeBookmark(bookmarkIndex);return;}const s=live.current,next=[...s.bookmarks,{id:crypto.randomUUID(),section:s.section,page:s.page,anchor:s.anchor,progress:s.scroll,title:isPdf?`第 ${s.page+1} 页`:s.doc?.sections[s.section]?.title}];s.bookmarks=next;setBookmarks(next);persist();}
 function jumpPage(index:number){if(isPdf)pdf.current?.goToPage(index);else command('page',index);}
 function jumpHit(hit:SearchHit,index:number,q=hitQuery){setActiveHit(index);goSection(hit.section,{find:{query:hit.query||q,index:hit.occurrence}});}
 async function loadSearch(offset=0,target?:number){
  const q=term.trim();if(!q||!doc)return;
  if(isPdf){pdf.current?.find(q);return;}
  const id=++searchRequest.current;searchAbort.current?.abort();const c=new AbortController();searchAbort.current=c;setSearchBusy(true);
  try{
   const params=new URLSearchParams({fid:String(file.id),q,offset:String(offset),limit:'50',encoding});
   const result=await api<{results:SearchHit[];total:number}>('/api/reader-search?'+params,undefined,c.signal);
   if(id!==searchRequest.current)return;
   setHits(result.results);setHitTotal(result.total);setHitOffset(offset);setHitQuery(q);
   command('hits',q);
   if(target!=null&&result.results[target-offset])jumpHit(result.results[target-offset],target,q);
  }catch(e:any){if(e.name!=='AbortError')onError(e.message);}finally{if(id===searchRequest.current)setSearchBusy(false);}
 }
 useEffect(()=>{
  if(!search){searchRequest.current++;searchAbort.current?.abort();setSearchBusy(false);command('hits','');pdf.current?.find('');return;}
  if(!doc)return;
  searchRequest.current++;searchAbort.current?.abort();setSearchBusy(false);setHits([]);setHitTotal(0);setActiveHit(-1);
  if(!term.trim()){command('hits','');pdf.current?.find('');return;}
  const timer=setTimeout(()=>loadSearch(),220);return()=>{clearTimeout(timer);searchRequest.current++;searchAbort.current?.abort();};
 },[term,search,doc?.fid]);
 function stepHit(direction:number){
  if(isPdf){pdf.current?.find(term,direction<0,true);return;}
  if(!hitTotal)return;
  const target=activeHit<0?(direction>0?0:hitTotal-1):(activeHit+direction+hitTotal)%hitTotal;
  if(target>=hitOffset&&target<hitOffset+hits.length)jumpHit(hits[target-hitOffset],target);else loadSearch(Math.floor(target/50)*50,target);
 }
 const atStart=isPdf?page<=0:section===0&&(settings.mode==='scrolled'?scroll<=0:page<=0);
 const atEnd=isPdf?page>=pages-1:doc?section===doc.sections.length-1&&(settings.mode==='scrolled'?scroll>=.999:page>=pages-1):false;
 const rootStyle=settings.customColors?({'--bg':settings.backgroundColor,'--text':settings.textColor,background:settings.backgroundColor,color:settings.textColor} as React.CSSProperties):undefined;
 return <div className={'reader paper-'+settings.paper} style={rootStyle}>
  <header className="reader-bar">
   <button className="icon-button" onClick={close} title={readingMode?'关闭当前书籍':'返回书库'} aria-label={readingMode?'关闭当前书籍':'返回书库'}><ArrowLeft size={19}/></button>
   <button className={'icon-button '+(toc?'active':'')} onClick={()=>{setToc(!toc);setSearch(false);}} title="目录"><List size={19}/></button>
   <div className="reader-name">{cleanTitle(book.name)}</div>
   <button className={'icon-button '+(search?'active':'')} onClick={()=>{if(search)closeSearch();else{setSearch(true);setToc(false);}}} title="书内查找"><Search size={18}/></button>
   <button className={'icon-button '+(bookmarkIndex>=0?'active':'')} onClick={bookmark} disabled={!doc||loading} title="书签"><Bookmark size={18} fill={bookmarkIndex>=0?'currentColor':'none'}/></button>
   <button className="icon-button" onClick={()=>toggleFullscreen()} title={fullscreen?'退出全屏':'全屏'}>{fullscreen?<Minimize size={18}/>:<Maximize size={18}/>}</button>
   <button type="button" className={'reader-settings-button'+(preferences?' active':'')} onClick={()=>setPreferences(v=>!v)} title="阅读设置" aria-label="阅读设置" aria-expanded={preferences} aria-controls="reader-settings"><Settings2 size={18}/><span>阅读设置</span></button>
  </header>
  {search&&<form className="reader-search" onSubmit={e=>{e.preventDefault();loadSearch();}}><Search size={16}/><input aria-label="书内查找" autoFocus value={term} onChange={e=>setTerm(e.target.value)} placeholder="在整本书中查找"/><span aria-live="polite">{searchBusy||pdfFind.pending?'查找中…':isPdf?`${pdfFind.current} / ${pdfFind.total}`:`${activeHit<0?0:activeHit+1} / ${hitTotal}`}</span><button type="button" className="icon-button" title="上一个匹配" onClick={()=>stepHit(-1)} disabled={isPdf?!pdfFind.total:!hitTotal}><ChevronLeft size={16}/></button><button type="button" className="icon-button" title="下一个匹配" onClick={()=>stepHit(1)} disabled={isPdf?!pdfFind.total:!hitTotal}><ChevronRight size={16}/></button><button type="button" className="icon-button" title="关闭查找" onClick={closeSearch}><X size={15}/></button></form>}
  <div className="reader-content">
   {toc&&<aside className="reader-toc"><div className="panel-heading">目录<button className="icon-button" onClick={()=>setToc(false)} title="关闭目录"><X size={15}/></button></div>
    {isPdf&&outline.length?outline.map((item,index)=><button key={index} style={{paddingLeft:10+Math.min(item.depth,5)*12}} className={page===item.page?'selected':''} onClick={()=>{pdf.current?.goToPage(item.page);setToc(false);}}>{item.title}</button>):doc?.sections.map((s,index)=><button key={index} className={(isPdf?page===index:section===index)?'selected':''} onClick={()=>{if(isPdf){pdf.current?.goToPage(index);setToc(false);}else goSection(index);}}>{s.title}</button>)}
    {bookmarks.length>0&&<><div className="section-label">书签</div>{bookmarks.map((b,index)=><div className="bookmark-row" key={b.id||index}><button onClick={()=>{if(isPdf){pdf.current?.goToPage(b.page);setToc(false);}else goSection(b.section,{page:b.page,anchor:b.anchor,progress:b.progress});}}><Bookmark size={13}/><span>{b.title} · {b.page+1}</span></button><button className="icon-button" title="移除此书签" onClick={()=>removeBookmark(index)}><X size={13}/></button></div>)}</>}
   </aside>}
   {search&&!isPdf&&<aside className="reader-find-results" aria-label="书内查找结果"><div className="panel-heading">全书匹配</div>{!term.trim()?<p>输入文字查找整本书。</p>:searchBusy?<p>正在查找…</p>:!hitTotal?<p>未找到匹配内容。</p>:<>{hits.map((hit,index)=><button className={activeHit===hitOffset+index?'selected':''} key={hitOffset+index} onClick={()=>jumpHit(hit,hitOffset+index)}><strong>{hit.title}</strong><span>{hit.text}</span></button>)}<div className="reader-find-paging"><button className="icon-button" title="上一页查找结果" disabled={hitOffset===0} onClick={()=>loadSearch(Math.max(0,hitOffset-50))}><ChevronLeft size={15}/></button><span>{hitOffset+1}–{hitOffset+hits.length} / {hitTotal}</span><button className="icon-button" title="下一页查找结果" disabled={hitOffset+hits.length>=hitTotal} onClick={()=>loadSearch(hitOffset+50)}><ChevronRight size={15}/></button></div></>}</aside>}
   <div className="reader-page">
    {loading&&!readError&&<div className="reader-loading"><span className="spinner"/></div>}
    {readError&&<div className="reader-error" role="alert"><strong>暂时无法打开这本书</strong><p>{readError}</p><div><button className="primary" onClick={()=>setReload(v=>v+1)}>重试</button><button className="secondary" onClick={close}>{readingMode?'关闭当前书籍':'返回书库'}</button></div></div>}
    {doc&&!readError&&(isPdf?<PdfReader ref={pdf} fid={file.id} initialPage={live.current.page} initialLocation={live.current.pdfLocation} settings={settings} onReady={count=>{updatePage(Math.min(live.current.page,count-1),count);finishLoading();schedule();if(search&&term)pdf.current?.find(term);}} onPage={p=>{updatePage(p);if(loaded.current)schedule();}} onFind={setPdfFind} onOutline={setOutline} onLocation={place=>{live.current.pdfLocation=place;if(loaded.current)schedule();}} onError={fail}/>:<iframe ref={frame} title={doc.sections[section]?.title||'书页'} src={resource(`/reader/${file.id}/${section}${encoding?'?encoding='+encodeURIComponent(encoding):''}`)} onError={()=>fail('书页加载失败，请重试。')} sandbox="allow-scripts allow-same-origin"/>)}
   </div>
   {preferences&&<section id="reader-settings" className="reading-settings popover" aria-label="阅读设置"><div className="panel-heading">阅读设置<button className="icon-button" onClick={()=>setPreferences(false)} title="关闭阅读设置"><X size={15}/></button></div><div className="reader-settings-scope"><button className={scope==='global'?'active':''} onClick={()=>changeScope('global')}>全部书籍</button><button className={scope==='book'?'active':''} onClick={()=>changeScope('book')}>仅当前书</button></div><ReaderPreferences value={settings} onChange={changeSettings} kind={doc?.kind}/>{!isPdf&&<label className="preference-row reader-encoding"><span>文件编码</span><select value={encoding} onChange={e=>{persist();if(!readingMode)localStorage.setItem('qingjian.encoding.'+file.bid,e.target.value);setEncoding(e.target.value);}}><option value="">自动识别</option><option value="utf-8">UTF-8</option><option value="gb18030">GB18030 / GBK</option><option value="utf-16">UTF-16</option><option value="big5">Big5</option></select></label>}</section>}
  </div>
  <footer className="reader-footer"><button className="icon-button" onClick={()=>turn(-1)} disabled={!loaded.current||atStart} title="上一页"><ChevronLeft size={18}/></button><span>{isPdf?'':doc?.sections[section]?.title}</span>{settings.showProgress&&<><div className="page-position">{settings.mode==='paginated'||isPdf?<><input aria-label="页码" type="number" min="1" max={pages} value={page+1} onChange={e=>{const value=Number(e.target.value);if(Number.isFinite(value)&&value>=1)jumpPage(Math.max(0,Math.min(pages-1,value-1)));}}/><span>/ {pages}</span></>:<span>{Math.round(scroll*100)}%</span>}</div><span className="book-progress">{percent()}%</span></>}{settings.showClock&&<time className="reader-clock">{clock.toLocaleTimeString('zh-CN',{hour:'2-digit',minute:'2-digit'})}</time>}<button className="icon-button" onClick={()=>turn(1)} disabled={!loaded.current||atEnd} title="下一页"><ChevronRight size={18}/></button></footer>
 </div>;
}
