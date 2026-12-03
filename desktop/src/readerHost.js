import {WheelGate} from './readerNavigation.mjs';

// Yuyue owns the live position; React never guesses a page from an older event.
const send=data=>parent.postMessage({qingjian:{section:Number(document.getElementById('yy-content')?.dataset.section||0),...data}},'*');
window.addEventListener('error',event=>{
  if(event.message||event.target?.tagName==='SCRIPT')send({type:'error',message:event.message||'阅读组件加载失败，请重试。'});
},true);
window.addEventListener('unhandledrejection',event=>send({type:'error',message:event.reason?.message||String(event.reason||'书页排版失败，请重试。')}));
const at=()=>window.yy?{page:yy.currentPage(),anchor:yy.anchor(),...yy.geometry()}:{};
let preferences={animated:true,wheelPaging:true,wheelReverse:false,wheelThreshold:35,wheelInterval:280,keyboardPaging:true,autoNextChapter:true,scrollChapters:'single'};
let neighbors={previous:null,next:null};
const wheel=new WheelGate();
let lastBoundary=-Infinity;

function report(){send({type:'position',...at()});}
function boundary(direction,manual=false){
  if((manual||preferences.autoNextChapter)&&performance.now()-lastBoundary>350){lastBoundary=performance.now();send({type:'boundary',edge:direction<0?'start':'end',manual});}
}
function turn(direction){
  if(!window.yy)return;
  if(yy.settings().mode==='scrolled'){
    const max=Math.max(0,document.documentElement.scrollHeight-innerHeight);
    if((direction<0&&scrollY<=1)||(direction>0&&scrollY>=max-2)){boundary(direction,true);return;}
    window.scrollBy({top:direction*innerHeight*.88,behavior:preferences.animated?'smooth':'instant'});
  }else{
    const page=yy.currentPage(),count=yy.geometry().pageCount;
    if((direction<0&&page<=0)||(direction>0&&page>=count-1)){boundary(direction);return;}
    if(direction<0)yy.prevPage(preferences.animated);else yy.nextPage(preferences.animated);
  }
  report();
}
function applyExtraStyles(value,preview=false){
  const root=document.documentElement;
  const needsRelayout=root.style.getPropertyValue('--qj-letter-spacing')!==`${value.letterSpacing??0}px`||root.style.getPropertyValue('--qj-font-weight')!==String(value.fontWeight??400);
  root.style.setProperty('--qj-letter-spacing',`${value.letterSpacing??0}px`);
  root.style.setProperty('--qj-font-weight',String(value.fontWeight??400));
  root.style.setProperty('--qj-brightness',String((preview?100:value.brightness??100)/100));
  return needsRelayout;
}
function syncNeighbors(){
  const continuous=preferences.mode==='scrolled'&&preferences.scrollChapters==='continuous';
  yy.setContinuousNeighbors?.(continuous?neighbors.previous:null,continuous?neighbors.next:null);
}
function applyPreferences(value){
  preferences={...preferences,...value};value=preferences;
  const custom=value.customColors?`--yy-p-bg:${value.backgroundColor};--yy-p-ink:${value.textColor};--yy-p-ink-2:${value.textColor};color-scheme:${['dark','kaminight'].includes(value.paper)?'dark':'light'}`:null;
  const font=value.font==='custom'?(value.customFont?.trim()?`"${value.customFont.replaceAll('"','')}",serif`:'serif'):value.font;
  const cols=value.cols==='auto'?(innerWidth>=1100?2:1):value.cols;
  const needsRelayout=applyExtraStyles(value);
  yy.applySettings({...value,font,cols,motion:value.animated?'full':'reduced',paperStyle:custom});
  if(needsRelayout)yy.relayout();
  syncNeighbors();
}

window.yyNative={postMessage:raw=>{const data=JSON.parse(raw);if(window.yy)data.anchor=yy.anchor();send(data);}};
window.addEventListener('message',event=>{
  if(event.source!==parent||!event.data.command||!window.yy)return;
  const {command,value}=event.data;
  switch(command){
    case 'settings':applyPreferences(value);break;
    case 'neighbors':neighbors=value;syncNeighbors();break;
    case 'preview-settings':applyExtraStyles(value,true);return;
    case 'turn':turn(Number(value));return;
    case 'next':turn(1);return;
    case 'prev':turn(-1);return;
    case 'edge':yy.scrollToSectionEdge(typeof value==='object'?value.edge:value,typeof value==='object'?value.carry:undefined);break;
    case 'page':yy.scrollToPage(value,false);break;
    case 'sentence':yy.scrollToSentence(value,false,{align:'top'});break;
    case 'anchor':yy.restorePosition(value);break;
    case 'element':yy.scrollToAnchor(value,false,{align:'top'});break;
    case 'find':send({type:'find',...yy.findHit(value.query,value.index)});break;
    case 'hits':yy.setHits(value);break;
    case 'scroll-progress':{
      const chapter=document.getElementById('yy-continuous-chapter');
      window.scrollTo({top:(chapter?.offsetTop||0)+value*Math.max(0,(chapter?.offsetHeight||document.documentElement.scrollHeight)-innerHeight),behavior:'instant'});break;
    }
  }
  report();
  if(['edge','page','sentence','anchor','element','find','scroll-progress'].includes(command))send({type:'placed',...at()});
});
document.addEventListener('click',event=>{
  const link=event.target instanceof Element?event.target.closest('a'):null;
  if(!link)return;
  const href=link.getAttribute('href')||'';
  if(link.hasAttribute('data-qj-section')||href.startsWith('#')){
    event.preventDefault();
    let anchor=link.getAttribute('data-qj-anchor')||href.slice(1);
    try{anchor=decodeURIComponent(anchor);}catch{}
    send({type:'navigate',targetSection:link.hasAttribute('data-qj-section')?Number(link.getAttribute('data-qj-section')):Number(document.getElementById('yy-content')?.dataset.section||0),element:anchor});
  }
});
window.addEventListener('resize',()=>{if(window.yy&&innerWidth>0&&innerHeight>0&&preferences.cols==='auto')applyPreferences(preferences);});
document.addEventListener('keydown',event=>{
  const key=event.key;
  if(key==='Escape'||key==='F11'||((event.ctrlKey||event.metaKey)&&['f','j'].includes(key.toLowerCase()))||
    (preferences.keyboardPaging&&['ArrowLeft','ArrowRight','PageUp','PageDown','Home','End',' '].includes(key))){
    event.preventDefault();send({type:'key',key,shift:event.shiftKey,ctrl:event.ctrlKey||event.metaKey});
  }
});
window.addEventListener('wheel',event=>{
  if(!window.yy||event.ctrlKey||!preferences.wheelPaging)return;
  const scrolled=yy.settings().mode==='scrolled';
  if(scrolled){
    if(preferences.scrollChapters==='single')return;
    const max=Math.max(0,document.documentElement.scrollHeight-innerHeight);
    const direction=Math.sign(event.deltaY);
    if((direction<0&&scrollY<=1)||(direction>0&&scrollY>=max-2)){
      const move=wheel.push(event,{...preferences,wheelReverse:false},performance.now(),innerHeight);
      if(move)boundary(move);
    }
    return;
  }
  event.preventDefault();event.stopPropagation();
  const move=wheel.push(event,preferences,performance.now(),innerHeight);
  if(move)turn(move);
},{passive:false,capture:true});
