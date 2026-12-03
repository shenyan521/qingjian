import {forwardRef,useEffect,useImperativeHandle,useRef} from 'react';
import {resource,session} from './api';
import {ReaderSettings} from './readerDefaults';
import {WheelGate} from './readerNavigation.mjs';
import {readPdfOutline} from './pdfOutline';
import 'pdfjs-dist/web/pdf_viewer.css';

export type PdfFindState={current:number;total:number;pending:boolean};
export type PdfLocation={pageNumber:number;left:number;top:number};
export type PdfOutline={title:string;page:number;depth:number};
export interface PdfReaderHandle {turn:(direction:number)=>void;goToPage:(page:number)=>void;find:(query:string,previous?:boolean,again?:boolean)=>void;}
type Props={fid:number;initialPage:number;initialLocation?:PdfLocation;settings:ReaderSettings;
 onReady:(count:number)=>void;onPage:(page:number)=>void;onError:(s:string)=>void;
 onFind?:(state:PdfFindState)=>void;onOutline?:(items:PdfOutline[])=>void;onLocation?:(place:PdfLocation)=>void};

export const PdfReader=forwardRef<PdfReaderHandle,Props>(function PdfReader(props,ref){
 const container=useRef<HTMLDivElement>(null),pages=useRef<HTMLDivElement>(null);
 const runtime=useRef<any>(null),callbacks=useRef(props),wheel=useRef(new WheelGate());
 callbacks.current=props;
 function goToPage(page:number){const view=runtime.current?.viewer;if(view?.pagesCount)view.currentPageNumber=Math.max(1,Math.min(view.pagesCount,page+1));}
 function find(query:string,previous=false,again=false){
  if(!query.trim()){runtime.current?.bus.dispatch('findbarclose',{source:runtime.current.viewer});callbacks.current.onFind?.({current:0,total:0,pending:false});return;}
  runtime.current?.bus.dispatch('find',{source:runtime.current.viewer,type:again?'again':'',query,
   caseSensitive:false,entireWord:false,highlightAll:true,findPrevious:previous,matchDiacritics:false});
 }
 function applySettings(){
  const rt=runtime.current;if(!rt)return;
  const value=callbacks.current.settings;
  rt.viewer.scrollMode=value.mode==='scrolled'?rt.ScrollMode.VERTICAL:rt.ScrollMode.PAGE;
  rt.viewer.currentScaleValue=value.pdfScale==='custom'?String(value.pdfZoom/100):value.pdfScale==='page'?'page-fit':'page-width';
 }
 useImperativeHandle(ref,()=>({goToPage,turn:direction=>{const view=runtime.current?.viewer;if(view)goToPage(view.currentPageNumber-1+direction);},find}),[]);
 useEffect(()=>{
  let active=true,task:any,observer:ResizeObserver|undefined;
  const initialPage=props.initialPage,initialLocation=props.initialLocation;
  (async()=>{
   const pdfjs=await import('pdfjs-dist');
   const worker=await import('pdfjs-dist/build/pdf.worker.mjs?url');
   const {EventBus,PDFLinkService,PDFFindController,PDFViewer,ScrollMode}=await import('pdfjs-dist/web/pdf_viewer.mjs');
   if(!active||!container.current||!pages.current)return;
   pdfjs.GlobalWorkerOptions.workerSrc=worker.default;
   const bus=new EventBus(),links=new PDFLinkService({eventBus:bus});
   const controller=new PDFFindController({eventBus:bus,linkService:links});
   const viewer=new PDFViewer({container:container.current,viewer:pages.current,eventBus:bus,linkService:links,findController:controller});
   runtime.current={viewer,bus,links,ScrollMode};links.setViewer(viewer);
   bus.on('pagesinit',()=>{
    if(!active)return;
    applySettings();
    const page=Math.max(0,Math.min(viewer.pagesCount-1,initialPage));
    viewer.currentPageNumber=page+1;
    const place=initialLocation;
    if(place?.pageNumber===page+1)viewer.scrollPageIntoView({pageNumber:page+1,destArray:[null,{name:'XYZ'},place.left,place.top,null]});
    callbacks.current.onPage(page);callbacks.current.onReady(viewer.pagesCount);
   });
   bus.on('pagechanging',({pageNumber}:any)=>{if(active)callbacks.current.onPage(pageNumber-1);});
   bus.on('updateviewarea',({location}:any)=>{if(active)callbacks.current.onLocation?.({pageNumber:location.pageNumber,left:location.left,top:location.top});});
   const found=(event:any)=>{if(active)callbacks.current.onFind?.({current:event.matchesCount?.current||0,total:event.matchesCount?.total||0,pending:event.state===3});};
   bus.on('updatefindmatchescount',found);bus.on('updatefindcontrolstate',found);
   bus.on('pagerendered',({error}:any)=>{if(active&&error)callbacks.current.onError(error.message||String(error));});
   observer=new ResizeObserver(()=>{if(active&&viewer.pagesCount){applySettings();viewer.update();}});
   observer.observe(container.current);
   const assets=new URL('pdfjs/',document.baseURI).href;
   task=pdfjs.getDocument({url:resource(`/reader/${props.fid}/original`),httpHeaders:{'X-Session':session},
    cMapUrl:assets+'cmaps/',cMapPacked:true,standardFontDataUrl:assets+'standard_fonts/',wasmUrl:assets+'wasm/'});
   const pdf=await task.promise;
   if(!active){await task.destroy();return;}
   links.setDocument(pdf);viewer.setDocument(pdf);
   const items=await readPdfOutline(pdf);
   if(active)callbacks.current.onOutline?.(items);
  })().catch(error=>{if(active)callbacks.current.onError(error.message);});
  return()=>{
   active=false;observer?.disconnect();
   const rt=runtime.current;runtime.current=null;
   rt?.viewer.setDocument(null);rt?.links.setDocument(null);
   task?.destroy().catch(()=>{});
  };
 },[props.fid]);
 useEffect(applySettings,[props.settings.mode,props.settings.pdfScale,props.settings.pdfZoom]);
 useEffect(()=>{
  const node=container.current;if(!node)return;
  const listener=(event:WheelEvent)=>{
   const prefs=callbacks.current.settings,rt=runtime.current;
   if(!rt||event.ctrlKey||!prefs.wheelPaging||prefs.mode==='scrolled')return;
   if((event.deltaY>0&&node.scrollTop+node.clientHeight<node.scrollHeight-3)||(event.deltaY<0&&node.scrollTop>1))return;
   event.preventDefault();
   const direction=wheel.current.push(event,prefs,performance.now(),node.clientHeight);
   if(direction)goToPage(rt.viewer.currentPageNumber-1+direction);
  };
  node.addEventListener('wheel',listener,{passive:false});return()=>node.removeEventListener('wheel',listener);
 },[]);
 return <div ref={container} className="pdf-canvas pdf-viewer-container" style={{position:'absolute',inset:0,filter:`brightness(${props.settings.brightness/100})`}}><div ref={pages} className="pdfViewer"/></div>;
});
