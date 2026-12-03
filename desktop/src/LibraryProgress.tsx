export function LibraryProgress({library,compact=false}:{library:any;compact?:boolean}){
  if(!library)return null;
  const scanning=Boolean(library.scanning);
  const enumerating=scanning&&library.scan_phase==='enumerating';
  const indexingFiles=Boolean(library.indexing_files);
  const indexingSource=Boolean(library.indexing);
  const active=scanning||indexingFiles||indexingSource;
  if(!active)return null;
  const done=scanning?library.scan_processed||0:indexingFiles?library.index_processed||0:library.body_rows||0;
  const total=scanning?library.scan_total||0:indexingFiles?library.index_total||0:library.source_total||0;
  const percent=enumerating?undefined:total?Math.min(100,100*done/total):0;
  const current=scanning?library.current_book||library.current_file:indexingFiles?library.index_current:library.source_current;
  const label=enumerating?'初次发现书籍':scanning?'初次扫描书库':library.paused?'索引已暂停':'索引正文';
  return <div className={'library-progress '+(compact?'compact':'')} role="status" aria-live="polite">
    <div className="library-progress-heading"><span>{label}</span><span>{enumerating?`${total.toLocaleString()} 个`:percent===undefined?'':`${Math.round(percent)}%`}</span></div>
    <progress max="100" value={percent} aria-label="书库扫描进度"/>
    {!enumerating&&<div className="library-progress-count">{done.toLocaleString()} / {total.toLocaleString()}</div>}
    {current&&<div className="library-progress-current" title={current}>{current}</div>}
  </div>;
}
