import {test} from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';
import {buildSync} from 'esbuild';
import {fileURLToPath} from 'node:url';

const bundle=buildSync({
  entryPoints:[fileURLToPath(new URL('../../vendor/yuyue/reader/src/main.ts',import.meta.url))],
  bundle:true,write:false,format:'iife',target:'es2020',
}).outputFiles[0].text;

function bootReader(initialW,initialH){
  const winListeners=new Map(),docListeners=new Map(),messages=[],timers=[];
  let width=initialW,height=initialH,scrollWidthReads=0,createdPages=0,nextTimer=1;
  class Style{
    constructor(){this.props=new Map();}
    setProperty(k,v){this.props.set(k,String(v));}
    getPropertyValue(k){return this.props.get(k)||'';}
    removeProperty(k){this.props.delete(k);}
  }
  class ClassList{
    constructor(el){this.el=el;this.set=new Set();}
    add(...xs){xs.forEach(x=>this.set.add(x));}
    remove(...xs){xs.forEach(x=>this.set.delete(x));}
    contains(x){return this.set.has(x);}
    toggle(x,force){if(force===undefined)return this.set.has(x)?(this.set.delete(x),false):(this.set.add(x),true);if(force)this.set.add(x);else this.set.delete(x);return force;}
  }
  class Elem{
    constructor(tag){
      this.nodeType=1;this.nodeName=tag.toUpperCase();this.tagName=this.nodeName;
      this.attrs=new Map();this.children=[];this.parentNode=null;this.parentElement=null;
      this.style=new Style();this.classList=new ClassList(this);this.textContent='';
    }
    get childNodes(){return this.children;}
    get firstChild(){return this.children[0]||null;}
    get lastChild(){return this.children[this.children.length-1]||null;}
    get nextSibling(){if(!this.parentNode)return null;const i=this.parentNode.children.indexOf(this);return this.parentNode.children[i+1]||null;}
    get nextElementSibling(){return this.nextSibling;}
    get previousElementSibling(){if(!this.parentNode)return null;const i=this.parentNode.children.indexOf(this);return this.parentNode.children[i-1]||null;}
    setAttribute(k,v){this.attrs.set(k,String(v));}
    getAttribute(k){return this.attrs.has(k)?this.attrs.get(k):null;}
    hasAttribute(k){return this.attrs.has(k);}
    removeAttribute(k){this.attrs.delete(k);}
    appendChild(n){n.parentNode=this;n.parentElement=this;this.children.push(n);return n;}
    removeChild(n){const i=this.children.indexOf(n);if(i>=0)this.children.splice(i,1);n.parentNode=null;n.parentElement=null;return n;}
    contains(n){let c=n;while(c){if(c===this)return true;c=c.parentNode;}return false;}
    closest(){return null;}
    getElementsByTagName(){return [];}
    querySelector(){return null;}
    querySelectorAll(sel){return sel==='.s'?[span]:[];}
    getClientRects(){return [{left:24,top:56,width:100,height:24}];}
    addEventListener(){}
    removeEventListener(){}
    get scrollWidth(){scrollWidthReads++;return Math.max(width,1)*3;}
    get scrollHeight(){return Math.max(height,1);}
  }
  const root=new Elem('html');
  root.setAttribute('data-yy-mode','paginated');
  root.setAttribute('data-yy-paging','snap');
  root.setAttribute('data-yy-pending','');
  const body=new Elem('body');root.appendChild(body);
  const content=new Elem('main');content.setAttribute('data-section','0');body.appendChild(content);
  const p=new Elem('p');content.appendChild(p);
  const span=new Elem('span');span.classList.add('s');span.setAttribute('data-s','0');
  const textNode={nodeType:3,data:'测试正文',parentNode:span,parentElement:span};
  span.children.push(textNode);p.appendChild(span);

  const document={
    documentElement:root,body,scrollingElement:root,
    contains:n=>root.contains(n),
    getElementById:id=>id==='yy-content'?content:null,
    createElement:tag=>{if(tag==='yy-page')createdPages++;return new Elem(tag);},
    createDocumentFragment:()=>new Elem('#fragment'),
    createTreeWalker:()=>{let i=0;const nodes=[textNode];return {nextNode:()=>nodes[i++]||null};},
    createRange:()=>({setStart(){},setEnd(){},getClientRects:()=>[{left:24,top:56,width:16,height:24}]}),
    addEventListener:(n,fn)=>{if(!docListeners.has(n))docListeners.set(n,new Set());docListeners.get(n).add(fn);},
    removeEventListener:(n,fn)=>docListeners.get(n)?.delete(fn),
    fonts:{status:'loaded',ready:Promise.resolve(),addEventListener(){}},
  };
  const win={
    get innerWidth(){return width;},
    get innerHeight(){return height;},
    pageXOffset:0,pageYOffset:0,scrollX:0,scrollY:0,
    location:{search:'',origin:'http://127.0.0.1:1'},
    yyNative:{postMessage:raw=>messages.push(JSON.parse(raw))},
    addEventListener:(n,fn,opts)=>{if(!winListeners.has(n))winListeners.set(n,new Set());const wrap=opts?.once?(...a)=>{winListeners.get(n)?.delete(wrap);fn(...a);}:fn;winListeners.get(n).add(wrap);},
    removeEventListener:(n,fn)=>winListeners.get(n)?.delete(fn),
    setTimeout:(fn,ms)=>{const id=nextTimer++;timers.push({id,fn,ms});return id;},
    clearTimeout:id=>{const i=timers.findIndex(t=>t.id===id);if(i>=0)timers.splice(i,1);},
    scrollTo(){},
  };
  win.window=win;win.parent=win;
  const ctx=vm.createContext({
    window:win,document,location:win.location,performance:{now:()=>0},
    URLSearchParams,getComputedStyle:()=>({getPropertyValue:()=>'24',fontSize:'18px',fontFamily:'serif',textIndent:'0',marginTop:'0',marginBottom:'0',textAlign:'start',direction:'ltr',letterSpacing:'normal',color:'#000',display:'block',lineHeight:'30px'}),
    setTimeout:win.setTimeout,clearTimeout:win.clearTimeout,
    requestAnimationFrame:()=>1,cancelAnimationFrame(){},
    ResizeObserver:class{observe(){}disconnect(){}},
    NodeFilter:{SHOW_TEXT:4},
    Math,Date,JSON,Object,Array,Map,Set,Promise,Number,String,RegExp,Error,parseInt,parseFloat,isFinite,NaN,Infinity,
  });
  vm.runInContext(bundle,ctx);
  function resize(w,h){width=w;height=h;for(const fn of [...(winListeners.get('resize')||[])])fn();}
  function flushTimers(){while(timers.length){const t=timers.shift();t.fn();}}
  async function settle(){for(let i=0;i<4;i++){flushTimers();await new Promise(r=>setImmediate(r));}}
  return {win,root,messages,resize,flushTimers,settle,stats:()=>({scrollWidthReads,createdPages})};
}

test('reader defers pagination until cross-origin iframe receives a non-zero viewport',async()=>{
  const r=bootReader(0,0);
  assert.equal(r.win.yy,undefined,'must not boot layout while viewport is 0x0');
  assert.equal(r.root.hasAttribute('data-yy-pending'),true);
  assert.equal(r.stats().scrollWidthReads,0);
  assert.equal(r.stats().createdPages,0);
  assert.equal(r.messages.length,0);

  r.resize(1280,760);
  await r.settle();
  assert.ok(r.win.yy,'boots once viewport becomes non-zero');
  assert.equal(r.root.hasAttribute('data-yy-pending'),false);
  const ready=r.messages.find(m=>m.type==='ready');
  assert.ok(ready,'posts ready message after non-zero layout');
  assert.equal(ready.pageWidth,1280);
  assert.equal(ready.pageHeight,760);
});

test('minimizing window to 0x0 skips relayout and restores cleanly when resized back',async()=>{
  const r=bootReader(1280,760);
  await r.settle();
  assert.equal(r.messages.find(m=>m.type==='ready')?.pageWidth,1280);
  const readsBefore=r.stats().scrollWidthReads;

  r.resize(0,0);
  r.win.yy.applySettings({fontSize:24});
  await r.settle();
  assert.equal(r.stats().scrollWidthReads,readsBefore,'must not measure at 0x0 while minimized');
  assert.equal(r.win.yy.geometry().pageWidth,1280);

  r.resize(1000,700);
  await r.settle();
  const layout=r.messages.findLast(m=>m.type==='layout');
  assert.ok(layout,'relayouts once window returns from minimize');
  assert.equal(layout.pageWidth,1000);
  assert.equal(layout.pageHeight,700);
});
