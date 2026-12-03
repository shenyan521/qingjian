import {useCallback,useEffect,useRef,useState} from 'react';
import {ArrowLeft,ArrowRight,BookOpen,FileText,LibraryBig,X} from 'lucide-react';
import {api,Book,BookFile,cleanTitle,connectReader} from './api';
import {Reader} from './Reader';

type OpenBook={book:Book;file:BookFile};
const invoke=<T,>(command:string,args?:Record<string,unknown>):Promise<T> => (window as any).__TAURI_INTERNALS__.invoke(command,args);

export function Startup(){
 const [mode,setMode]=useState<'choose'|'reader'>(()=>window.__QINGJIAN__?.mode==='reader'?'reader':'choose');
 const [current,setCurrent]=useState<OpenBook|null>(null),[busy,setBusy]=useState(false),[error,setError]=useState(''),[dragging,setDragging]=useState(false);
 const [archive,setArchive]=useState<{book:Book;file:BookFile;members:{name:string;size:number}[]}|null>(null);
 const connection=useRef<Promise<void>|null>(null),working=useRef(false),libraryStarting=useRef(false);
 const connect=useCallback(()=>{
  if(!connection.current)connection.current=invoke<string>('start_reader_mode').then(connectReader).catch(e=>{connection.current=null;throw e;});
  return connection.current;
 },[]);
 const open=useCallback(async(paths:string[])=>{
  if(paths.length!==1){setError('请一次拖入一个书籍文件');return;}
  setMode('reader');setBusy(true);setError('');
  try{
   await connect();
   const {book}=await invoke<{book:Book}>('open_reader_file',{path:paths[0]});
   const file=book.desktop_files?.[0];if(!file)throw new Error('未找到书籍文件');
   if(file.format==='zip'){
    const data=await api('/api/archive',{fid:file.id});setArchive({book,file,members:data.members});
   }else{setArchive(null);setCurrent({book,file});}
  }catch(e:any){setError(String(e?.message||e));}finally{setBusy(false);}
 },[connect]);
 useEffect(()=>{
  let stopped=false;
  const receive=async()=>{
   if(working.current||libraryStarting.current)return;
   working.current=true;
   try{const files=await invoke<string[]>('take_reader_files');if(!stopped&&files.length)await open(files);}catch(e:any){if(!stopped)setError(String(e?.message||e));}finally{working.current=false;}
  };
  const drag=(event:Event)=>{const status=(event as CustomEvent).detail;setDragging(status==='enter');if(status==='drop')void receive();};
  window.addEventListener('qingjian-file-drag',drag);
  const timer=setInterval(receive,500);void receive();
  return()=>{stopped=true;clearInterval(timer);window.removeEventListener('qingjian-file-drag',drag);};
 },[open]);
 useEffect(()=>{
  const close=()=>void invoke('finish_close');
  (window as any).__QINGJIAN_CLOSE_READY__=true;
  window.addEventListener('qingjian-close-request',close);
  // Keep the browser from navigating away if it also receives an HTML file drop.
  const prevent=(event:DragEvent)=>event.preventDefault();
  window.addEventListener('dragover',prevent);window.addEventListener('drop',prevent);
  return()=>{(window as any).__QINGJIAN_CLOSE_READY__=false;window.removeEventListener('qingjian-close-request',close);window.removeEventListener('dragover',prevent);window.removeEventListener('drop',prevent);};
 },[]);
 async function library(){
  if(working.current||libraryStarting.current)return;
  libraryStarting.current=true;setBusy(true);setError('');
  try{await invoke('start_library_mode');}catch(e:any){setError(String(e?.message||e));setBusy(false);libraryStarting.current=false;}
 }
 async function member(name:string){
  if(!archive||busy)return;setBusy(true);setError('');
  try{
   const data=await api('/api/archive-read',{fid:archive.file.id,member:name});
   const file=await api<BookFile>('/api/file?fid='+data.fid);
   setCurrent({book:{...archive.book,bid:file.bid,name:cleanTitle(name.split(/[\\/]/).pop()||name)},file});setArchive(null);
  }catch(e:any){setError(String(e?.message||e));}finally{setBusy(false);}
 }
 return <>
  {current?<Reader key={current.file.id} book={current.book} file={current.file} onClose={()=>{setCurrent(null);setError('');}} onError={setError}/>:<main className="startup-shell" data-mode={mode}>
   <header className="startup-header"><span className="startup-brand"><BookOpen size={23} strokeWidth={1.6}/>青简</span>{mode==='reader'&&<button className="startup-back" disabled={busy} onClick={()=>{setMode('choose');setError('');}}><ArrowLeft size={15}/>选择模式</button>}</header>
   {mode==='choose'?<section className="mode-picker" aria-label="选择启动模式">
    <span className="startup-eyebrow">在书海里，或在一页间</span><h1>今天，怎么读？</h1><p>管理你的藏书，或随手打开一本。</p>
    <div className="mode-options">
     <button className="mode-option" data-testid="mode-library" disabled={busy} onClick={library}><span className="mode-icon"><LibraryBig size={29} strokeWidth={1.5}/></span><h2>书库模式</h2><p>搜索、分类和管理书籍<br/>接着上次的位置继续读</p><span className="mode-action">进入书库<ArrowRight size={17}/></span></button>
     <button className="mode-option" data-testid="mode-reader" disabled={busy} onClick={()=>{setMode('reader');setError('');}}><span className="mode-icon"><BookOpen size={29} strokeWidth={1.5}/></span><h2>阅读模式</h2><p>拖入一本书，直接阅读<br/>免解锁 · 不入库 · 不保留记录</p><span className="mode-action">开始阅读<ArrowRight size={17}/></span></button>
    </div>
   </section>:<section className="reader-drop" aria-label="拖入书籍"><div className="drop-book"><BookOpen size={56} strokeWidth={1}/></div><span className="startup-eyebrow">阅读模式</span><h1>把一本书拖到这里</h1><p>松开后，开始阅读。</p><span className="drop-formats">TXT / EPUB / PDF / Word / ZIP 等</span><span className="drop-note">无需解锁，退出程序后不保留书籍和阅读记录。</span></section>}
   <footer className="startup-footer">也可以把书籍文件拖到青简启动程序上，直接开始阅读。</footer>
  </main>}
  {archive&&<div className="overlay"><section className="modal archive-modal" aria-label="选择压缩包内的书籍"><div className="sheet-header"><h2>选择一本书开始阅读</h2><button className="icon-button" aria-label="关闭压缩包" onClick={()=>setArchive(null)}><X size={18}/></button></div><div className="archive-members">{archive.members.length?archive.members.map(m=><button className="file-row" key={m.name} disabled={busy} onClick={()=>member(m.name)}><FileText size={17}/><span>{m.name}</span></button>):<p className="subtle-empty">压缩包内没有支持的书籍文件</p>}</div></section></div>}
  {busy&&<div className="startup-loading" role="status"><span className="spinner"/>正在打开…</div>}
  {error&&<div className="toast" role="alert"><span>{error}</span><button aria-label="关闭提示" onClick={()=>setError('')}><X size={15}/></button></div>}
  {dragging&&<div className="file-drop-overlay"><BookOpen size={42} strokeWidth={1.2}/><strong>松开，打开这本书</strong></div>}
 </>;
}
