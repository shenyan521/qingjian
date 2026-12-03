import {useEffect,useMemo,useRef,useState,ReactNode} from 'react';
import {ChevronLeft,ChevronRight} from 'lucide-react';
import {Found,Result} from './api';

export type SearchPageSize=20|40|100|0;
export function loadSearchPageSize():SearchPageSize {
 try{const value=localStorage.getItem('qingjian.search.pageSize');if(value!==null&&['20','40','100','0'].includes(value))return Number(value) as SearchPageSize;}catch{}
 return 40;
}

type Props={
 found:Found;
 random:Result[]|null;
 busy:boolean;
 pageSize:SearchPageSize;
 resetKey:string;
 onPageSize:(size:SearchPageSize)=>void;
 onPage:(page:number)=>void;
 onToggleFolded?:(show:boolean)=>void;
 sort?:string;
 onSort?:(sort:string)=>void;
 renderRow:(result:Result,index:number)=>ReactNode;
 empty:ReactNode;
};

export function SearchResults({found,random,busy,pageSize,resetKey,onPageSize,onPage,onToggleFolded,sort,onSort,renderRow,empty}:Props){
 const viewport=useRef<HTMLDivElement>(null);
 const [scrollTop,setScrollTop]=useState(0),[height,setHeight]=useState(800);
 const results=random||found.results,total=random?random.length:found.total;
 const unlimited=!random&&pageSize===0;
 const offsets=useMemo(()=>{
  const values=[0];for(const result of results)values.push(values.at(-1)!+(result.hits?.length?160:112));return values;
 },[results]);
 useEffect(()=>{if(viewport.current)viewport.current.scrollTop=0;setScrollTop(0);},[resetKey]);
 useEffect(()=>{
  const element=viewport.current;if(!element)return;
  const update=()=>setHeight(element.clientHeight||800);update();
  const observer=new ResizeObserver(update);observer.observe(element);return()=>observer.disconnect();
 },[]);
 function indexAt(y:number){let low=0,high=results.length;while(low<high){const mid=(low+high)>>>1;if(offsets[mid]<y)low=mid+1;else high=mid;}return Math.max(0,low-1);}
 const start=unlimited?Math.max(0,indexAt(scrollTop)-6):0;
 const end=unlimited?Math.min(results.length,indexAt(scrollTop+height)+8):results.length;
 const pageCount=pageSize?Math.max(1,Math.ceil(total/pageSize)):1;
 return <>
  <div className="results-caption" data-testid="results-summary" data-total={total}>
   <span aria-live="polite">{random?'随机五本':`${total.toLocaleString()} 本`}{!random&&found.semantic_used&&<em className="semantic-tag">· 语义剧情</em>}</span>
   {busy&&<span className="spinner small" aria-label="检索中"/>}
   <div className="results-controls">
    {!random&&onSort&&<select className="result-sort" value={sort||'relevance'} aria-label="结果排序" onChange={event=>onSort(event.target.value)}>
     <option value="relevance">相关度</option><option value="wc_desc">字数降序</option><option value="wc_asc">字数升序</option><option value="newest">最新加入</option>
    </select>}
    <label className="result-page-size"><span>每页</span><select value={pageSize} aria-label="搜索结果每页数量" onChange={event=>onPageSize(Number(event.target.value) as SearchPageSize)}>
     <option value={20}>20 本</option><option value={40}>40 本</option><option value={100}>100 本</option><option value={0}>全部</option>
    </select></label>
   </div>
  </div>
  {!random&&found.semantic_error&&<div className="semantic-notice" role="status">{found.semantic_error}</div>}
  {!random&&((found.folded_banter_total||0)>0||found.showing_folded_banter)&&<div className="banter-fold-bar" data-testid="banter-fold-bar">
   {found.showing_folded_banter
    ?<><span>正查看 {(found.folded_banter_total||total).toLocaleString()} 本吐槽/假设命中</span><button type="button" className="text-button" onClick={()=>onToggleFolded?.(false)}>返回正式结果</button></>
    :<><span>已折叠 {(found.folded_banter_total||0).toLocaleString()} 本吐槽/假设命中</span><button type="button" className="text-button" onClick={()=>onToggleFolded?.(true)}>查看</button></>}
  </div>}
  <div className={'results-scroll'+(unlimited?' results-unlimited':'')} data-testid="results-list" ref={viewport} onScroll={event=>{if(unlimited)setScrollTop(event.currentTarget.scrollTop);}} aria-busy={busy}>
   {unlimited&&start>0&&<div aria-hidden="true" style={{height:offsets[start]}}/>}
   {results.slice(start,end).map((result,index)=>unlimited?<div className="results-virtual-row" key={result.book.bid} style={{height:offsets[start+index+1]-offsets[start+index]}}>{renderRow(result,start+index)}</div>:renderRow(result,start+index))}
   {unlimited&&end<results.length&&<div aria-hidden="true" style={{height:offsets[results.length]-offsets[end]}}/>}
   {!results.length&&!busy&&empty}
  </div>
  {!random&&pageSize!==0&&total>pageSize&&<footer className="pagination" data-testid="results-pagination">
   <button type="button" className="icon-button" title="上一页" aria-label="上一页" disabled={busy||found.page<=1} onClick={()=>onPage(found.page-1)}><ChevronLeft size={16}/></button>
   <div><input type="number" min={1} max={pageCount} value={found.page} aria-label="搜索结果页码" onChange={event=>{const value=Number(event.target.value);if(Number.isFinite(value)&&value>=1)onPage(Math.min(pageCount,Math.floor(value)));}}/><span>/ {pageCount}</span></div>
   <button type="button" className="icon-button" title="下一页" aria-label="下一页" disabled={busy||found.page>=pageCount} onClick={()=>onPage(found.page+1)}><ChevronRight size={16}/></button>
  </footer>}
 </>;
}
