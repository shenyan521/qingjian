import {test} from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import vm from 'node:vm';
import {transformSync} from 'esbuild';
import {sectionDestination} from '../src/readerNavigation.mjs';

const compile=name=>transformSync(fs.readFileSync(new URL('../src/'+name,import.meta.url),'utf8'),{loader:name.endsWith('tsx')?'tsx':'ts',format:'cjs',jsx:'automatic'}).code;
const defaultsModule={exports:{}};vm.runInNewContext(compile('readerDefaults.ts'),{module:defaultsModule,exports:defaultsModule.exports});
const code=compile('Reader.tsx');

// Exercise the component's effects and event handlers without a browser or desktop input.
function reader({progress={},fetchSearch,fetchDocument}={}){
 const slots=[],effects=[],listeners=new Map(),timers=new Map(),saved=[],defaultsSaved=[],commands=[],errors=[];
 let index=0,dirty=true,tree,closed=0,nextTimer=0;
 const frame={postMessage:message=>commands.push(message)},hooks={
  useRef:value=>{const i=index++;return slots[i]??=( {current:value} );},
  useState:value=>{const i=index++;if(!(i in slots))slots[i]=typeof value==='function'?value():value;return [slots[i],next=>{slots[i]=typeof next==='function'?next(slots[i]):next;dirty=true;}];},
  useEffect:(fn,deps)=>{const i=index++,previous=slots[i];if(!previous||deps?.some((value,n)=>!Object.is(value,previous.deps[n]))){effects.push(()=>{previous?.cleanup?.();slots[i]={deps,cleanup:fn()};});}},
 };
 const doc={fid:0,bid:'b0',kind:'html',title:'测试书',sections:[{title:'第一章',chars:2000},{title:'第二章',chars:1000}],progress};
 const api=async(route,body,signal)=>route.startsWith('/api/reader?')?(fetchDocument?fetchDocument(signal):structuredClone(doc)):route==='/api/settings'?{reader:defaultsModule.exports.READER_DEFAULTS}:fetchSearch?.(route,body,signal);
 const jsx=(type,props)=>({type,props:props||{}}),module={exports:{}};
 const imports={react:hooks,'react/jsx-runtime':{jsx,jsxs:jsx},'lucide-react':new Proxy({},{get:(_,name)=>String(name)}),
  './api':{api,resource:route=>'http://local'+route,origin:'http://local',cleanTitle:s=>s},
  './readerDefaults':defaultsModule.exports,'./ReaderPreferences':{ReaderPreferences:'Preferences'},
  './readerPreferencesStore':{saveReaderDefaults:async value=>defaultsSaved.push(structuredClone(value)),flushReaderDefaults:async()=>{}},
  './readingProgressStore':{saveReadingProgress:async(bid,value,keepalive)=>saved.push({bid,value:structuredClone(value),keepalive}),flushReadingProgress:async()=>{},readingProgress:(_,value)=>value},
  './PdfReader':{PdfReader:'PDF'},'./readerNavigation.mjs':{sectionDestination}};
 const events={addEventListener:(name,fn)=>{if(!listeners.has(name))listeners.set(name,new Set());listeners.get(name).add(fn);},removeEventListener:(name,fn)=>listeners.get(name)?.delete(fn)};
 vm.runInNewContext(code,{module,exports:module.exports,require:name=>{assert.ok(name in imports,name);return imports[name];},structuredClone,Date,Math,Number,Promise,AbortController,URLSearchParams,crypto:globalThis.crypto,
  window:{...events},document:{...events,visibilityState:'visible',fullscreenElement:null},localStorage:{getItem:()=>null,setItem(){}},
  setTimeout:(fn,delay)=>{const id=++nextTimer;timers.set(id,{fn,delay});return id;},clearTimeout:id=>timers.delete(id),setInterval:()=>++nextTimer,clearInterval(){}});
 function visit(node,fn){if(!node||typeof node!=='object')return;if(Array.isArray(node)){node.forEach(n=>visit(n,fn));return;}fn(node);visit(node.props?.children,fn);}
 function render(){index=0;dirty=false;tree=module.exports.Reader({book:{bid:'b0',name:'测试书'},file:{id:0,bid:'b0'},onError:e=>errors.push(e),onClose:()=>closed++});visit(tree,node=>{if(node.type==='iframe')node.props.ref.current={contentWindow:frame};});while(effects.length)effects.shift()();}
 async function settle(){for(let i=0;i<8;i++){await new Promise(setImmediate);let attempts=0;while(dirty){assert.ok(attempts++<15,'stable component render');render();}}}
 function emit(name,event={}){for(const handler of listeners.get(name)||[])handler(event);}
 function message(value){emit('message',{origin:'http://local',source:frame,data:{qingjian:{section:0,...value}}});}
 function element(predicate){let found;visit(tree,node=>{if(predicate(node))found=node;});assert.ok(found,'component element exists');return found;}
 function runTimers(delay){for(const [id,timer] of [...timers])if(timer.delay===delay){timers.delete(id);timer.fn();}}
 render();return {settle,message,emit,element,runTimers,saved,defaultsSaved,commands,errors,closed:()=>closed,unmount:()=>{for(const slot of slots)slot?.cleanup?.();}};
}

test('restored long-paragraph position is saved on native close and cached before unmount',async()=>{
 const anchor={v:2,s:5,offset:1240,page:16,dy:null};
 const app=reader({progress:{fid:0,page:16,section:0,anchor,bookmarks:[{page:16,section:0,anchor}]}});
 await app.settle();app.message({type:'ready',pageCount:25});await app.settle();
 assert.equal(app.commands.find(m=>m.command==='anchor').value.offset,1240);
 assert.equal(app.saved.length,0,'no progress is overwritten before placement');
 app.message({type:'placed',page:16,pageCount:25,anchor});await app.settle();
 app.emit('qingjian-save-position');await app.settle();
 assert.equal(app.saved.at(-1).value.anchor.offset,1240);
 assert.equal(app.saved.at(-1).value.bookmarks.length,1);
 app.unmount();assert.equal(app.saved.at(-1).value.page,16);
});

test('reader script failure ends loading and keeps the failed location unsaved',async()=>{
 const app=reader({progress:{section:1,page:9}});await app.settle();
 app.message({section:1,type:'error',message:'书页排版失败'});await app.settle();
 assert.equal(app.element(n=>n.props.role==='alert').props.children[1].props.children,'书页排版失败');
 app.emit('pagehide');await app.settle();assert.equal(app.saved.length,0);app.unmount();
});

test('a document request that never completes can time out and be retried',async()=>{
 let signal;
 const app=reader({fetchDocument:s=>{signal=s;return new Promise(()=>{});}});await app.settle();
 app.runTimers(60_000);await app.settle();
 assert.ok(app.element(n=>n.props.role==='alert'));
 assert.equal(signal.aborted,true);
 app.element(n=>n.type==='button'&&n.props.children==='重试').props.onClick();await app.settle();
 assert.equal(signal.aborted,false);assert.equal(app.saved.length,0);app.unmount();
});

test('missing placement acknowledgement stops the spinner without overwriting progress',async()=>{
 const app=reader();await app.settle();app.message({type:'ready',pageCount:20});await app.settle();
 app.runTimers(60_000);await app.settle();
 assert.ok(app.element(n=>n.props.role==='alert'));
 assert.equal(app.saved.length,0);app.unmount();
});

test('PDF initialization has a timeout and successful PDF loading cancels it',async()=>{
 const fetchDocument=()=>({fid:0,bid:'b0',kind:'pdf',title:'PDF',sections:[{title:'第 1 页',chars:0}],progress:{}});
 const stalled=reader({fetchDocument});await stalled.settle();stalled.runTimers(60_000);await stalled.settle();
 assert.ok(stalled.element(n=>n.props.role==='alert'));assert.equal(stalled.saved.length,0);stalled.unmount();
 const loaded=reader({fetchDocument});await loaded.settle();
 loaded.element(n=>n.type==='PDF').props.onReady(5);await loaded.settle();
 loaded.runTimers(60_000);await loaded.settle();
 assert.deepEqual(loaded.errors,[]);assert.ok(loaded.element(n=>n.type==='PDF'));loaded.unmount();
});

test('a find result crossing a layout split navigates with its local query and occurrence',async()=>{
 const app=reader({fetchSearch:async()=>({results:[{section:0,occurrence:2,title:'第一章',text:'银月',query:'银'}],total:1})});
 await app.settle();app.message({type:'ready',pageCount:20});app.message({type:'placed',page:0,pageCount:20});await app.settle();
 app.element(n=>n.type==='button'&&n.props.title==='书内查找').props.onClick();await app.settle();
 app.element(n=>n.type==='input'&&n.props['aria-label']==='书内查找').props.onChange({target:{value:'银月'}});await app.settle();
 app.runTimers(220);await app.settle();
 app.element(n=>n.type==='button'&&n.props.children?.[0]?.type==='strong'&&n.props.children[0].props.children==='第一章').props.onClick();await app.settle();
 const find=app.commands.findLast(m=>m.command==='find');assert.equal(find.value.query,'银');assert.equal(find.value.index,2);app.unmount();
});

test('closing book find cancels its outstanding request and ignores its late result',async()=>{
 let resolve,signal;
 const app=reader({fetchSearch:(route,body,s)=>{signal=s;return new Promise(r=>resolve=r);}});
 await app.settle();app.message({type:'ready',pageCount:2});app.message({type:'placed',page:0,pageCount:2});await app.settle();
 app.element(n=>n.type==='button'&&n.props.title==='书内查找').props.onClick();await app.settle();
 app.element(n=>n.type==='input'&&n.props['aria-label']==='书内查找').props.onChange({target:{value:'银月'}});await app.settle();
 app.runTimers(220);await app.settle();assert.equal(signal.aborted,false);
 app.element(n=>n.type==='button'&&n.props.title==='关闭查找').props.onClick();await app.settle();
 assert.equal(signal.aborted,true);
 const before=app.commands.length;resolve({results:[{section:1,occurrence:0,title:'第二章',text:'银月'}],total:1});await app.settle();
 assert.ok(!app.commands.slice(before).some(m=>m.command==='hits'&&m.value==='银月'));
 app.unmount();
});

test('a page change followed immediately by window exit saves the newest page',async()=>{
 const app=reader();await app.settle();app.message({type:'ready',pageCount:10});app.message({type:'placed',page:0,pageCount:10});await app.settle();
 app.message({type:'position',page:7,pageCount:10,anchor:{v:2,s:20,offset:17,page:7}});
 app.emit('pagehide');await app.settle();
 assert.equal(app.saved.at(-1).keepalive,true);assert.equal(app.saved.at(-1).value.page,7);
 assert.equal(app.saved.at(-1).value.anchor.offset,17);app.unmount();
});

test('the labeled upper-right settings button opens its panel and Escape closes it',async()=>{
 const app=reader();await app.settle();
 const settingsButton=()=>app.element(n=>n.type==='button'&&n.props['aria-label']==='阅读设置');
 assert.equal(settingsButton().props['aria-expanded'],false);
 assert.equal(settingsButton().props.children[1].props.children,'阅读设置');
 const toolbar=app.element(n=>n.type==='header'&&n.props.className==='reader-bar');
 assert.equal(toolbar.props.children.at(-1),settingsButton());
 settingsButton().props.onClick();await app.settle();
 const panel=app.element(n=>n.type==='section'&&n.props['aria-label']==='阅读设置');
 assert.equal(panel.props.id,settingsButton().props['aria-controls']);
 assert.equal(settingsButton().props['aria-expanded'],true);
 app.emit('keydown',{key:'Escape',target:{matches:()=>false},preventDefault(){}});await app.settle();
 assert.equal(settingsButton().props['aria-expanded'],false);
 assert.equal(app.closed(),0,'Escape dismisses settings without closing the book');
 settingsButton().props.onClick();await app.settle();
 app.element(n=>n.type==='button'&&n.props.title==='关闭阅读设置').props.onClick();await app.settle();
 assert.equal(settingsButton().props['aria-expanded'],false);app.unmount();
});

test('reader settings apply immediately and respect global versus current-book scope',async()=>{
 const app=reader();await app.settle();
 app.message({type:'ready',pageCount:10});app.message({type:'placed',page:0,pageCount:10});await app.settle();
 app.element(n=>n.type==='button'&&n.props['aria-label']==='阅读设置').props.onClick();await app.settle();
 let preferences=app.element(n=>n.type==='Preferences');
 preferences.props.onChange({...preferences.props.value,fontSize:28,lineHeight:2.2,paper:'dark'});await app.settle();
 assert.equal(app.commands.at(-1).command,'settings');
 assert.equal(app.commands.at(-1).value.fontSize,28);
 assert.equal(app.defaultsSaved.at(-1).paper,'dark');
 app.runTimers(400);await app.settle();
 assert.equal(app.saved.at(-1).value.useBookSettings,false);
 assert.equal(app.saved.at(-1).value.settings.lineHeight,2.2);
 app.element(n=>n.type==='button'&&n.props.children==='仅当前书').props.onClick();await app.settle();
 const globalWrites=app.defaultsSaved.length;
 preferences=app.element(n=>n.type==='Preferences');
 preferences.props.onChange({...preferences.props.value,fontSize:32});await app.settle();
 app.runTimers(400);await app.settle();
 assert.equal(app.defaultsSaved.length,globalWrites);
 assert.equal(app.saved.at(-1).value.useBookSettings,true);
 assert.equal(app.saved.at(-1).value.settings.fontSize,32);
 assert.equal(app.commands.at(-1).value.fontSize,32);
 assert.deepEqual(app.errors,[]);app.unmount();
});

test('continuous chapters preload neighbors, carry the scroll offset and save the newly visible chapter',async()=>{
 const app=reader({progress:{useBookSettings:true,settings:{mode:'scrolled',scrollChapters:'continuous',autoNextChapter:false}}});
 await app.settle();app.message({type:'ready',pageCount:10});app.message({type:'placed',page:0,pageCount:10});await app.settle();
 let neighbors=app.commands.find(command=>command.command==='neighbors').value;
 assert.equal(neighbors.previous,null);assert.ok(neighbors.next.includes('/reader/0/1?yy-preview=1'));
 app.message({type:'continuousEdge',deltaY:1,offset:37});await app.settle();
 assert.ok(app.element(node=>node.type==='iframe').props.src.includes('/reader/0/1'));
 app.message({section:1,type:'ready',pageCount:8});await app.settle();
 const edge=app.commands.findLast(command=>command.command==='edge').value;
 assert.equal(edge.edge,'start');assert.equal(edge.carry,37);
 neighbors=app.commands.findLast(command=>command.command==='neighbors').value;
 assert.ok(neighbors.previous.includes('/reader/0/0?yy-preview=1'));assert.equal(neighbors.next,null);
 const anchor={v:2,s:3,offset:90,page:0,dy:-37};
 app.message({section:1,type:'placed',page:0,pageCount:8,anchor,progress:0.03});await app.settle();
 app.emit('pagehide');await app.settle();
 assert.equal(app.saved.at(-1).value.section,1);assert.equal(app.saved.at(-1).value.anchor.offset,90);
 assert.equal(app.saved.at(-1).value.settings.scrollChapters,'continuous');
 app.message({section:1,type:'continuousEdge',deltaY:-1,offset:24});await app.settle();
 app.message({section:0,type:'ready',pageCount:10});await app.settle();
 const back=app.commands.findLast(command=>command.command==='edge').value;
 assert.equal(back.edge,'end');assert.equal(back.carry,24);
 app.unmount();
});

test('single-chapter scrolling ignores continuous seam events',async()=>{
 const app=reader({progress:{useBookSettings:true,settings:{mode:'scrolled',scrollChapters:'single'}}});
 await app.settle();app.message({type:'ready',pageCount:10});app.message({type:'placed',page:0,pageCount:10});await app.settle();
 const source=app.element(node=>node.type==='iframe').props.src;
 app.message({type:'continuousEdge',deltaY:1,offset:30});await app.settle();
 assert.equal(app.element(node=>node.type==='iframe').props.src,source);
 app.unmount();
});

test('reading preferences expose rolling chapters and keep older saved settings usable',()=>{
 const module={exports:{}},jsx=(type,props)=>({type,props:props||{}});let value=defaultsModule.exports.readerSettings({mode:'scrolled'});
 assert.equal(value.scrollChapters,'single');
 const imports={react:{useState:()=>['reading',()=>{}]},'react/jsx-runtime':{jsx,jsxs:jsx},'lucide-react':new Proxy({},{get:(_,name)=>String(name)}),'./readerDefaults':defaultsModule.exports};
 vm.runInNewContext(compile('ReaderPreferences.tsx'),{module,exports:module.exports,require:name=>imports[name]});
 let tree=module.exports.ReaderPreferences({value,onChange:next=>{value=next;}});
 const elements=[];function visit(node){if(!node||typeof node!=='object')return;if(Array.isArray(node)){node.forEach(visit);return;}elements.push(node);visit(node.props?.children);}visit(tree);
 const select=elements.find(node=>node.props['aria-label']==='章节滚动方式');assert.ok(select);
 assert.deepEqual(Array.from(select.props.children,option=>option.props.value),['single','continuous']);
 select.props.onChange({target:{value:'continuous'}});assert.equal(value.scrollChapters,'continuous');assert.equal(value.mode,'scrolled');
 tree=module.exports.ReaderPreferences({value,kind:'pdf',onChange(){}});elements.length=0;visit(tree);
 assert.ok(!elements.some(node=>node.props['aria-label']==='章节滚动方式'));
});
