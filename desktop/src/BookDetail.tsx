import React from 'react';
import {Archive,ArrowRight,BookOpen,FileText,FolderOpen,MessageSquare,MoreHorizontal,Star} from 'lucide-react';
import {Book,BookFile,Hit,cleanTitle} from './api';
import {extractHighlightTokens,formatFileSize,formatWords,pathBasename,stripChapterPrefix} from './searchState';

export function Highlight({text,term,terms}:{text:string;term:string;terms?:string[]}){
 const tokens=extractHighlightTokens(term,terms);
 if(!tokens.length)return <>{text}</>;
 const lower=new Set(tokens.map(t=>t.toLowerCase()));
 const parts=text.split(new RegExp('('+tokens.map(t=>t.replace(/[.*+?^${}()|[\]\\]/g,'\\$&')).join('|')+')','ig'));
 return <>{parts.map((part,index)=>lower.has(part.toLowerCase())?<mark key={index}>{part}</mark>:part)}</>;
}

type Props={
 shown:Book|null;
 detail:Book|null;
 committed:string;
 highlightTerms?:string[];
 hits:Hit[];
 liked:boolean;
 commentCount:number;
 activeTags:string[];
 onRead:(book:Book,file?:BookFile,jumpQuery?:string)=>void;
 onToggleLike:(book:Book)=>void;
 onOpenComments:(book:Book)=>void;
 onToggleTag:(tag:string)=>void;
 onRevealFile:(fid:number)=>void;
 onMoreMenu:(event:React.MouseEvent,book:Book)=>void;
};

export function BookDetail({
 shown,
 detail,
 committed,
 highlightTerms,
 hits,
 liked,
 commentCount,
 activeTags,
 onRead,
 onToggleLike,
 onOpenComments,
 onToggleTag,
 onRevealFile,
 onMoreMenu,
}:Props){
 if(!shown){
  return <div className="detail-empty" data-testid="detail-empty"><BookOpen size={40} strokeWidth={1.1}/><span>选择一本书查看详情</span></div>;
 }

 const metaParts=[
  shown.length,
  shown.nchar?formatWords(shown.nchar):null,
  shown.formats?.length?shown.formats.map(f=>f.toUpperCase()).join(' / '):null,
 ].filter(Boolean);

 const tagList=[...new Set([...(shown.tags||[]),...(shown.xps||[])])].slice(0,18);

 return <div className="detail-content" data-testid="book-detail" data-bid={shown.bid}>
  <div className="detail-topline">
   <span>{shown.cls_name}{shown.h_label?` · ${shown.h_label}`:''}</span>
   <button
    type="button"
    className="icon-button"
    aria-label="更多操作"
    title="更多操作"
    data-testid="detail-more"
    onClick={e=>{e.stopPropagation();onMoreMenu(e,shown);}}
   ><MoreHorizontal size={18}/></button>
  </div>

  <h2 className="detail-title">{cleanTitle(shown.name)}</h2>
  {metaParts.length>0&&<div className="detail-meta">{metaParts.join(' · ')}</div>}

  <div className="detail-actions">
   <button type="button" className="primary read-button" data-testid="detail-read" onClick={()=>onRead(shown)}>
    <BookOpen size={15}/><span>{detail?.progress?.fid!=null?'继续阅读':'开始阅读'}</span>
   </button>
   <button
    type="button"
    className={'secondary'+(liked?' favorited':'')}
    aria-pressed={liked}
    data-testid="detail-favorite"
    onClick={()=>onToggleLike(shown)}
   >
    <Star size={15} fill={liked?'currentColor':'none'}/><span>{liked?'已收藏':'收藏'}</span>
   </button>
   <button type="button" className="secondary" data-testid="detail-comments" onClick={()=>onOpenComments(shown)}>
    <MessageSquare size={15}/><span>{commentCount?`笔记 ${commentCount}`:'笔记'}</span>
   </button>
  </div>

  {hits.length>0&&<section className="detail-hit" data-testid="detail-hits" aria-label="匹配内容">
   <div className="detail-hit-head">
    <span className="section-heading-inline">匹配内容 · {hits.length} 处</span>
    <button type="button" className="text-button" data-testid="detail-jump-hit" onClick={()=>onRead(shown)}>跳转原文 <ArrowRight size={13}/></button>
   </div>
   {hits.map((hit,idx)=>{
    const cleanText=stripChapterPrefix(hit.text,hit.chapter);
    const jumpToken=hit.hl?.[0]||highlightTerms?.[0]||committed;
    return <button type="button" className="detail-hit-item" key={idx} onClick={()=>onRead(shown,undefined,jumpToken)}>
     {(hit.reality_label||hit.chapter)&&<div className="detail-hit-meta">
      {hit.reality_label&&<span className={'reality-badge '+(hit.reality||'')}>{hit.reality_label}</span>}
      {hit.chapter&&<span className="hit-chapter">{hit.chapter}</span>}
     </div>}
     <p><Highlight text={cleanText} term={committed} terms={hit.hl?.length?hit.hl:highlightTerms}/></p>
    </button>;
   })}
  </section>}

  {shown.intro&&<section className="detail-section" aria-label="书籍简介">
   <p className="book-intro">{shown.intro}</p>
  </section>}

  {tagList.length>0&&<section className="detail-section" aria-label="书籍标签">
   <div className="detail-tags">
    {tagList.map(tag=>{
     const selected=activeTags.includes(tag);
     return <button
      type="button"
      key={tag}
      aria-pressed={selected}
      className={selected?'selected':''}
      onClick={()=>onToggleTag(tag)}
     >{selected?`+ ${tag}`:tag}</button>;
    })}
   </div>
  </section>}

  <section className="detail-section" data-testid="detail-files" aria-label="本地文件">
   <div className="section-heading"><span>文件</span><span>{detail?.desktop_files?.length||0}</span></div>
   {!detail?<div className="file-loading"><span className="spinner small"/></div>
   :detail.desktop_files?.length?detail.desktop_files.map(file=><div className={'file-row '+(!file.present?'missing':'')} key={file.id}>
    <button type="button" className="file-main" disabled={!file.present} onClick={()=>onRead(shown,file)}>
     {file.format==='zip'?<Archive size={17}/>:<FileText size={17}/>}
     <span>
      <strong>{pathBasename(file.rel)}</strong>
      <small>{file.format.toUpperCase()} · {formatFileSize(file.size)}{file.state==='error'?` · ${file.error||'读取失败'}`:''}</small>
     </span>
    </button>
    <button
     type="button"
     className="icon-button"
     aria-label="打开所在文件夹"
     title="打开所在文件夹"
     disabled={!file.present}
     onClick={()=>onRevealFile(file.id)}
    ><FolderOpen size={15}/></button>
   </div>)
   :<div className="file-unavailable">未发现本地文件</div>}
  </section>
 </div>;
}
