import {test} from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import vm from 'node:vm';
import {transformSync} from 'esbuild';

function compile(relPath){
 return transformSync(fs.readFileSync(new URL(relPath,import.meta.url),'utf8'),{
  loader:'tsx',
  format:'cjs',
  jsx:'automatic',
 }).code;
}

const searchStateCode=compile('../src/searchState.ts');
const searchBarCode=compile('../src/SearchBar.tsx');
const bookDetailCode=compile('../src/BookDetail.tsx');
const panelsCode=compile('../src/Panels.tsx');

function loadModule(code,imports={}){
 const module={exports:{}};
 const jsx=(type,props)=>({type,props:props||{}});
 const defaultImports={
  'react/jsx-runtime':{jsx,jsxs:jsx,Fragment:'Fragment'},
  'lucide-react':new Proxy({},{get:(_,name)=>String(name)}),
  './api':{cleanTitle:s=>s,stamp:()=>'2026-12-03 16:00:00',saveDownload:()=>{},changeLibrary:async()=>{},api:async()=>({})},
  ...imports,
 };
 vm.runInNewContext(code,{
  module,
  exports:module.exports,
  require:name=>{
   if(name in defaultImports)return defaultImports[name];
   throw new Error(`Unexpected import: ${name}`);
  },
  window:{addEventListener(){},removeEventListener(){}},
  requestAnimationFrame:fn=>fn(),
  localStorage:{getItem:()=>null,setItem(){},removeItem(){}},
  Math,Number,Object,Array,Set,Map,RegExp,JSON,String,Boolean,Promise,Error,
 });
 return module.exports;
}

function createHarness(renderModule,exportName,extraImports={}){
 return function mount(initialProps){
  const slots=[],effects=[];let index=0,dirty=true,tree,props=initialProps;
  const hooks={
   useRef:v=>{const i=index++;return slots[i]??={current:v};},
   useState:v=>{const i=index++;if(!(i in slots))slots[i]=typeof v==='function'?v():v;return [slots[i],next=>{next=typeof next==='function'?next(slots[i]):next;if(!Object.is(next,slots[i])){slots[i]=next;dirty=true;}}];},
   useMemo:(fn,deps)=>{const i=index++,old=slots[i];if(!old||deps.some((v,n)=>!Object.is(v,old.deps[n])))slots[i]={deps,value:fn()};return slots[i].value;},
   useEffect:(fn,deps)=>{const i=index++,old=slots[i];if(!old||deps.some((v,n)=>!Object.is(v,old.deps[n])))effects.push(()=>{old?.cleanup?.();slots[i]={deps,cleanup:fn()};});},
  };
  const exports=loadModule(renderModule,{react:hooks,...extraImports});
  function visit(node,fn){
   if(!node||typeof node!=='object')return;
   if(Array.isArray(node)){node.forEach(item=>visit(item,fn));return;}
   fn(node);
   visit(node.props?.children,fn);
  }
  function settle(){
   let attempts=0;
   do{
    assert.ok(attempts++<12);
    dirty=false;index=0;
    tree=exports[exportName](props);
    while(effects.length)effects.shift()();
   }while(dirty);
  }
  function elements(fn){const list=[];visit(tree,n=>{if(fn(n))list.push(n);});return list;}
  function element(fn){const list=elements(fn);assert.ok(list.length,'expected element to exist');return list[0];}
  settle();
  return {
   element,
   elements,
   settle,
   rerender:patch=>{props={...props,...patch};dirty=true;settle();},
  };
 };
}

const searchState=loadModule(searchStateCode);

test('searchState inserts syntax cleanly, strips chapter prefixes, and builds filter condition chips',()=>{
 const phrase=searchState.insertSearchSyntax('校园','phrase');
 assert.equal(phrase.text,'校园 ""');
 assert.equal(phrase.caret,phrase.text.length-1);

 const ordered=searchState.insertSearchSyntax('救人','order');
 assert.equal(ordered.text,'救人 >> ');

 const win=searchState.insertSearchSyntax('救人 背叛 ~150','window');
 assert.equal(win.text,'救人 背叛 ~200');

 assert.equal(searchState.stripChapterPrefix('【第十二章 雨夜】正文内容','第十二章 雨夜'),'正文内容');

 const filters=searchState.normalizeFilters({
  cls:['a'],
  h:'1',
  wc:'3to30',
  format:'epub',
  path:'合集',
  tags_inc:['校园'],
  tags_exc:['虐主'],
  blocked_groups:['ntr'],
  topic:'campus',
  sort:'wc_desc',
 });
 assert.equal(searchState.countBasicFilters(filters,['a','b']),5);
 assert.equal(searchState.countRiskFilters(filters),1);
 assert.equal(searchState.countTagFilters(filters),2);
 assert.equal(searchState.countActiveFilters(filters,['a','b']),9);

 const chips=searchState.buildConditionChips(
  '救人 >> 背叛 -搞笑',
  {
   results:[],total:1,page:1,size:40,semantic_used:true,
   search_meta:{filter_banter:true,proximity:'scene',window_chars:300,ordered:true,positive_terms:['救人','背叛'],excluded_terms:['搞笑'],strict_excluded_terms:[]},
  },
  filters,
  {categories:[],presets:[{id:'campus',category:'c1',label:'校园日常',keywords:[]}]},
  {ntr:'背叛/NTR'},
  ['a','b'],
 );
 const labels=chips.map(c=>c.label);
 assert.ok(labels.includes('救人 >> 背叛'));
 assert.ok(labels.includes('-排除:搞笑'));
 assert.ok(labels.includes('题材:校园日常'));
 assert.ok(labels.includes('+校园'));
 assert.ok(labels.includes('-虐主'));
 assert.ok(labels.includes('排雷:背叛/NTR'));
 assert.ok(labels.includes('有 H'));
 assert.ok(labels.includes('字数:3–30 万'));
 assert.ok(labels.includes('格式:EPUB'));
 assert.ok(labels.includes('路径:合集'));
 assert.ok(labels.includes('分类 1/2'));
});

test('SearchBar removes mode/proximity/banter switches and exposes direct single-row discovery actions',()=>{
 const openedTabs=[];
 let randomCalls=0;
 const mountSearchBar=createHarness(searchBarCode,'SearchBar',{'./searchState':searchState});
 const app=mountSearchBar({
  view:'library',
  heading:'书库',
  query:'',
  filters:searchState.cloneDefaultFilters(),
  filterCount:2,
  riskCount:1,
  tagCount:1,
  filterOpen:false,
  presets:{categories:[{id:'c1',label:'日常'}],presets:[{id:'campus',category:'c1',label:'校园',keywords:[]}]},
  searchHistory:['救人 背叛'],
  conditionChips:[],
  inputRef:{current:null},
  onQueryChange:()=>{},
  onCommitQuery:()=>{},
  onClearQuery:()=>{},
  onClearHistory:()=>{},
  onSelectTopic:()=>{},
  onPatchFilters:()=>{},
  onResetConditions:()=>{},
  onOpenFilters:tab=>openedTabs.push(tab),
  onRandom:()=>{randomCalls++;},
 });

 // No scope tabs, no proximity switch, no banter switch, no select dropdowns.
 assert.equal(app.elements(n=>n.type==='select').length,0);
 assert.equal(app.elements(n=>n.props['data-testid']==='search-rail').length,0);
 assert.equal(app.elements(n=>n.props['data-testid']==='scope-semantic').length,0);
 assert.equal(app.elements(n=>n.props['data-testid']==='proximity-switch').length,0);
 assert.equal(app.elements(n=>n.props['data-testid']==='banter-switch').length,0);

 // Direct single-row discovery entry points route cleanly.
 assert.ok(app.element(n=>n.props['data-testid']==='toggle-topics'));
 app.element(n=>n.props['data-testid']==='open-filters').props.onClick();
 app.element(n=>n.props['data-testid']==='open-risk-filters').props.onClick();
 app.element(n=>n.props['data-testid']==='open-tag-filters').props.onClick();
 app.element(n=>n.props['data-testid']==='random-books').props.onClick();
 assert.deepEqual(openedTabs,['basic','risk','tags']);
 assert.equal(randomCalls,1);
});

test('BookDetail prioritizes clickable matched content above intro and avoids duplicate chapter prefix',()=>{
 const toggledTags=[];
 const readCalls=[];
 const mountDetail=createHarness(bookDetailCode,'BookDetail',{'./searchState':searchState});
 const book={
  bid:'b1',name:'测试书.txt',no:1,cls:'c1',cls_name:'变身',h:2,h_label:'无 H',
  method:'',person:'',length:'长篇',status:'',nchar:120000,nchunks:10,
  intro:'这是一段很长的简介',review:'',tags:['校园','日常'],xps:[],formats:['txt'],
  desktop_files:[{id:1,rel:'测试书.txt',bid:'b1',size:2048,format:'txt',present:1,state:'ok',error:''}],
 };
 const app=mountDetail({
  shown:book,detail:book,committed:'背叛',highlightTerms:['背叛'],
  hits:[{text:'【第十二章 雨夜】他在雨夜遭到背叛。',seq:1,hl:['背叛'],reality:'narration',reality_label:'旁白',chapter:'第十二章 雨夜'}],
  liked:true,commentCount:2,activeTags:['校园'],
  onRead:(b,f,q)=>readCalls.push({bid:b.bid,q}),onToggleLike:()=>{},onOpenComments:()=>{},
  onToggleTag:t=>toggledTags.push(t),onRevealFile:()=>{},onMoreMenu:()=>{},
 });

 const sections=app.elements(n=>n.type==='section');
 assert.equal(sections[0].props['aria-label'],'匹配内容');
 assert.equal(sections[1].props['aria-label'],'书籍简介');
 assert.ok(app.element(n=>n.props.className==='hit-chapter'&&n.props.children==='第十二章 雨夜'));
 assert.equal(app.element(n=>n.props['data-testid']==='detail-favorite').props['aria-pressed'],true);

 // Clicking matched paragraph opens reader with jump token.
 app.element(n=>n.props.className==='detail-hit-item').props.onClick();
 assert.deepEqual(readCalls,[{bid:'b1',q:'背叛'}]);

 app.element(n=>n.type==='button'&&n.props.children==='日常').props.onClick();
 assert.deepEqual(toggledTags,['日常']);
});

test('Filters drawer lands on requested tab and provides explicit dual-action tag buttons without instruction prose',async()=>{
 let current=searchState.cloneDefaultFilters();
 const mountFilters=createHarness(panelsCode,'Filters',{
  './searchState':searchState,
  './readerDefaults':{READER_DEFAULTS:{},readerSettings:x=>x},
  './ReaderPreferences':{ReaderPreferences:'ReaderPreferences'},
  './LibraryProgress':{LibraryProgress:'LibraryProgress'},
  './readerPreferencesStore':{saveReaderDefaults:async()=>{}},
  './api':{
   cleanTitle:s=>s,stamp:()=>'',saveDownload:()=>{},changeLibrary:async()=>{},
   api:async route=>{
    if(route==='/api/tags')return {tags:[['校园',12],['虐主',5]],xps:[]};
    if(route==='/api/conflicts')return {groups:[{id:'ntr',label:'背叛/NTR',severity:'high'}]};
    return {};
   },
  },
 });

 const app=mountFilters({
  value:current,
  onChange:next=>{current=next;app.rerender({value:current});},
  stats:{cls_counts:{a:{name:'变身'}}},
  initialTab:'risk',
  onClose:()=>{},
 });
 await new Promise(setImmediate);
 app.settle();

 assert.equal(app.element(n=>n.props['data-testid']==='filter-drawer').props['data-tab'],'risk');
 assert.equal(app.elements(n=>n.props.className==='conflict-hint').length,0);
 app.element(n=>n.props['data-testid']==='risk-ntr').props.onClick();
 assert.deepEqual(Array.from(current.blocked_groups),['ntr']);

 app.element(n=>n.props['data-testid']==='filter-tab-tags').props.onClick();
 app.settle();
 app.element(n=>n.props['aria-label']==='包含标签 校园').props.onClick();
 app.element(n=>n.props['aria-label']==='排除标签 虐主').props.onClick();
 assert.deepEqual(Array.from(current.tags_inc),['校园']);
 assert.deepEqual(Array.from(current.tags_exc),['虐主']);
});

test('Settings modal opens on requested tab, surfaces compact semantic status, and triggers unload cleanly',async()=>{
 const calls=[];
 const themes=[];
 const semUpdates=[];
 const mountSettings=createHarness(panelsCode,'Settings',{
  './searchState':searchState,
  './readerDefaults':{READER_DEFAULTS:{},readerSettings:x=>x},
  './ReaderPreferences':{ReaderPreferences:'ReaderPreferences'},
  './LibraryProgress':{LibraryProgress:'LibraryProgress'},
  './readerPreferencesStore':{saveReaderDefaults:async()=>{}},
  './api':{
   cleanTitle:s=>s,stamp:()=>'',saveDownload:()=>{},changeLibrary:async()=>{},
   api:async route=>{
    calls.push(route);
    if(route==='/api/settings')return {reader:{}};
    if(route==='/api/semantic/status')return {available:true,loaded:true,indexed_books:32562,indexed_samples:220259,local_embedded_books:0,disk_bytes:33344716,model_name:'model_optimized.onnx',idle_unload_secs:60};
    if(route==='/api/semantic/unload')return {available:true,loaded:false,indexed_books:32562,indexed_samples:220259,local_embedded_books:0,disk_bytes:33344716,model_name:'model_optimized.onnx',idle_unload_secs:60};
    return {};
   },
  },
 });

 const app=mountSettings({
  library:{root:'D:\\书库',files:1024,body_ready:true,scanning:false,profile:'D:\\profile'},
  theme:'light',
  setTheme:t=>themes.push(t),
  initialTab:'library',
  onSemanticChange:st=>semUpdates.push(st),
  onClose:()=>{},
  onError:()=>{},
  refresh:()=>{},
 });
 await new Promise(setImmediate);
 app.settle();

 assert.equal(app.element(n=>n.props['data-testid']==='settings-modal').props['data-tab'],'library');
 assert.ok(String(app.element(n=>n.props['data-testid']==='semantic-state-pill').props.children).includes('运行中'));

 await app.element(n=>n.props['data-testid']==='semantic-unload').props.onClick();
 app.settle();
 assert.ok(calls.includes('/api/semantic/unload'));
 assert.equal(app.element(n=>n.props['data-testid']==='semantic-state-pill').props.children,'待机 · 0 MB');
 assert.equal(semUpdates.at(-1).loaded,false);

 app.element(n=>n.props['data-testid']==='settings-tab-general').props.onClick();
 app.settle();
 app.element(n=>n.type==='button'&&n.props.children==='深色').props.onClick();
 assert.deepEqual(themes,['dark']);
});
