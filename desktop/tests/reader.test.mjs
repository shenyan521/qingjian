import {test} from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';
import {buildSync} from 'esbuild';
import {fileURLToPath} from 'node:url';
import {sectionDestination} from '../src/readerNavigation.mjs';

const code=buildSync({entryPoints:[fileURLToPath(new URL('../src/readerHost.js',import.meta.url))],bundle:true,write:false,format:'iife'}).outputFiles[0].text;
function host(start=1,chapter=null){
  const handlers=new Map(),messages=[],style=new Map(),neighbors=[],edges=[];let page=start,mode='paginated',time=1000,relayouts=0,restored=null;
  const parent={postMessage:m=>messages.push(m.qingjian)};
  const engine={currentPage:()=>page,geometry:()=>({section:0,pageCount:4}),anchor:()=>({s:page*10}),settings:()=>({mode}),
    nextPage:()=>{page=Math.min(3,page+1)},prevPage:()=>{page=Math.max(0,page-1)},scrollToPage:p=>{page=p},
    scrollToSectionEdge:(edge,carry)=>{edges.push({edge,carry});page=edge==='end'?3:0},setContinuousNeighbors:(previous,next)=>neighbors.push({previous,next}),scrollToSentence:s=>{page=Math.floor(s/10)},setHits(){},
    restorePosition:value=>{restored=value;page=value.page||0},scrollToAnchor:()=>{page=2},findHit:(query,index)=>({count:3,index}),
    applySettings:s=>{mode=s.mode||mode},relayout:()=>relayouts++};
  const context=vm.createContext({parent,yy:engine,innerWidth:1280,innerHeight:800,scrollY:200,
    performance:{now:()=>time},document:{getElementById:id=>id==='yy-content'?{dataset:{section:'0'}}:id==='yy-continuous-chapter'?chapter:null,documentElement:{scrollHeight:3000,style:{setProperty:(k,v)=>style.set(k,v),getPropertyValue:k=>style.get(k)||''}},addEventListener:(n,fn)=>handlers.set(n,fn)},
    window:{yy:engine,addEventListener:(n,fn)=>handlers.set(n,fn),scrollBy:({top})=>{context.scrollY=Math.max(0,Math.min(2200,context.scrollY+top))},scrollTo:({top})=>{context.scrollY=top}}});
  vm.runInContext(code,context);
  function wheel(delta,advance=300){time+=advance;const e={deltaY:delta,deltaX:0,deltaMode:0,ctrlKey:false,prevented:false,preventDefault(){this.prevented=true},stopPropagation(){}};handlers.get('wheel')(e);return e;}
  const command=(command,value)=>handlers.get('message')({source:parent,data:{command,value}});
  return {wheel,command,messages,context,page:()=>page,mode:()=>mode,style,neighbors,edges,relayouts:()=>relayouts,handlers,restored:()=>restored};
}

test('wheel can turn down and immediately back up within the debounce interval',()=>{
  const h=host(1);h.wheel(120);assert.equal(h.page(),2);h.wheel(-120,80);assert.equal(h.page(),1);
  h.wheel(-120,300);assert.equal(h.page(),0);
});

test('reader script and placement errors are reported to the parent instead of leaving it loading',()=>{
 const h=host();
 h.handlers.get('error')({message:'layout failed'});
 assert.equal(h.messages.at(-1).type,'error');assert.equal(h.messages.at(-1).message,'layout failed');
 h.handlers.get('unhandledrejection')({reason:new Error('position failed')});
 assert.equal(h.messages.at(-1).message,'position failed');
 const count=h.messages.length;h.handlers.get('error')({target:{tagName:'IMG'}});assert.equal(h.messages.length,count);
 h.handlers.get('error')({target:{tagName:'SCRIPT'}});assert.equal(h.messages.at(-1).type,'error');
});
test('previous chapter opens at its end and next chapter at its beginning',()=>{
  const h=host(0);h.wheel(-120);assert.equal(h.messages.at(-1).edge,'start');
  assert.deepEqual(sectionDestination(2,5,-1),{section:1,edge:'end'});
  h.command('edge','end');assert.equal(h.page(),3);h.wheel(120,500);assert.equal(h.messages.at(-1).edge,'end');
  assert.deepEqual(sectionDestination(2,5,1),{section:3,edge:'start'});assert.equal(sectionDestination(0,5,-1),null);
});
test('reverse and disabled wheel preferences affect actual page navigation',()=>{
  const h=host(2);h.command('settings',{wheelReverse:true});h.wheel(120);assert.equal(h.page(),1);
  h.command('settings',{wheelPaging:false});const e=h.wheel(-120);assert.equal(h.page(),1);assert.equal(e.prevented,false);
});
test('scrolled mode preserves native wheel scrolling and switches chapter at an edge',()=>{
  const h=host();h.command('settings',{mode:'scrolled',scrollChapters:'continuous'});const e=h.wheel(120);assert.equal(e.prevented,false);assert.equal(h.page(),1);
  h.command('turn',1);assert.ok(h.context.scrollY>200);h.context.scrollY=2200;h.wheel(120);assert.equal(h.messages.at(-1).edge,'end');
  h.context.scrollY=0;h.wheel(-120,500);assert.equal(h.messages.at(-1).edge,'start');
});
test('typesetting changes update the engine and recompute page geometry',()=>{
  const h=host();h.command('settings',{font:'custom',customFont:'Microsoft YaHei',fontSize:26,letterSpacing:1.5,fontWeight:600,brightness:75,cols:'auto'});
  assert.equal(h.style.get('--qj-letter-spacing'),'1.5px');assert.equal(h.style.get('--qj-font-weight'),'600');assert.equal(h.style.get('--qj-brightness'),'0.75');assert.ok(h.relayouts()>0);
});
test('keyboard preference stops page shortcuts while keeping find and exit available',()=>{
  const h=host();h.command('settings',{keyboardPaging:false});let prevented=false;
  const emit=key=>h.handlers.get('keydown')({key,ctrlKey:key==='f',metaKey:false,shiftKey:false,preventDefault(){prevented=true}});
  emit('PageUp');assert.equal(prevented,false);emit('f');assert.equal(h.messages.at(-1).key,'f');emit('Escape');assert.equal(h.messages.at(-1).key,'Escape');
});

test('restoring a long-paragraph anchor keeps its character offset and acknowledges placement',()=>{
  const h=host();h.command('anchor',{v:2,s:2,offset:1400,page:3,dy:12});
  assert.equal(h.restored().offset,1400);
  assert.equal(h.page(),3);
  assert.equal(h.messages.at(-1).type,'placed');
});

test('find and chapter-link commands report their completed navigation',()=>{
  const h=host();h.command('find',{query:'修仙',index:2});
  assert.equal(h.messages.find(m=>m.type==='find').count,3);
  assert.equal(h.messages.at(-1).type,'placed');
  h.command('element','footnote');assert.equal(h.page(),2);
  assert.equal(h.messages.at(-1).type,'placed');
});

test('chapter scrolling toggles neighbor previews and single mode stays at the chapter boundary',()=>{
 const h=host();h.command('neighbors',{previous:'/prev',next:'/next'});
 h.command('settings',{mode:'scrolled',scrollChapters:'continuous',fontSize:28,letterSpacing:1.5,fontWeight:600});
 assert.equal(h.neighbors.at(-1).next,'/next');
 h.command('settings',{scrollChapters:'single'});
 assert.equal(h.neighbors.at(-1).next,null);
 h.context.scrollY=2200;h.wheel(120);assert.ok(!h.messages.some(message=>message.type==='boundary'));
 h.command('turn',1);assert.equal(h.messages.find(message=>message.type==='boundary').manual,true);
 h.command('settings',{mode:'paginated'});assert.equal(h.neighbors.at(-1).previous,null);
});

test('continuous restoration uses the active chapter instead of its preview strips',()=>{
 const h=host(1,{offsetTop:800,offsetHeight:2000});
 h.command('settings',{mode:'scrolled',scrollChapters:'continuous'});
 h.command('scroll-progress',0.5);assert.equal(h.context.scrollY,1400);
 h.command('edge',{edge:'end',carry:33});assert.equal(h.edges.at(-1).carry,33);
 h.command('preview-settings',{letterSpacing:1.5,fontWeight:600,brightness:70});
 assert.equal(h.style.get('--qj-brightness'),'1');
 assert.equal(h.style.get('--qj-letter-spacing'),'1.5px');
});
