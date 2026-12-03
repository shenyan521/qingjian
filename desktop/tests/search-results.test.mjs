import {test} from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import vm from 'node:vm';
import {transformSync} from 'esbuild';

const code=transformSync(fs.readFileSync(new URL('../src/SearchResults.tsx',import.meta.url),'utf8'),{loader:'tsx',format:'cjs',jsx:'automatic'}).code;
const result=index=>({book:{bid:'b'+index,name:'书'+index},hits:index%2?[{text:'剧情摘要'}]:[]});
function mount(initial={},stored=null){
 const slots=[],effects=[],pages=[],sizes=[];let index=0,dirty=true,tree;
 const viewport={clientHeight:700,scrollTop:0};
 let props={found:{results:Array.from({length:20},(_,i)=>result(i)),total:225,page:1,size:20},random:null,busy:false,pageSize:20,resetKey:'initial',
  onPage:value=>pages.push(value),onPageSize:value=>sizes.push(value),renderRow:value=>({type:'article',props:{'data-bid':value.book.bid}}),empty:'空结果',...initial};
 const hooks={useRef:value=>{const i=index++;return slots[i]??={current:value};},
  useState:value=>{const i=index++;if(!(i in slots))slots[i]=typeof value==='function'?value():value;return [slots[i],next=>{next=typeof next==='function'?next(slots[i]):next;if(!Object.is(next,slots[i])){slots[i]=next;dirty=true;}}];},
  useMemo:(fn,deps)=>{const i=index++,old=slots[i];if(!old||deps.some((value,n)=>!Object.is(value,old.deps[n])))slots[i]={deps,value:fn()};return slots[i].value;},
  useEffect:(fn,deps)=>{const i=index++,old=slots[i];if(!old||deps.some((value,n)=>!Object.is(value,old.deps[n])))effects.push(()=>{old?.cleanup?.();slots[i]={deps,cleanup:fn()};});}};
 const module={exports:{}},jsx=(type,props)=>({type,props:props||{}});
 vm.runInNewContext(code,{module,exports:module.exports,require:name=>name==='react'?hooks:name==='react/jsx-runtime'?{jsx,jsxs:jsx}:new Proxy({},{get:(_,name)=>String(name)}),
  ResizeObserver:class{observe(){}disconnect(){}},localStorage:{getItem:()=>stored},Number,Object,JSON,Math});
 function visit(node,fn){if(!node||typeof node!=='object')return;if(Array.isArray(node)){node.forEach(value=>visit(value,fn));return;}fn(node);visit(node.props?.children,fn);}
 function settle(){let attempts=0;do{assert.ok(attempts++<12);dirty=false;index=0;tree=module.exports.SearchResults(props);visit(tree,node=>{if(node.props.ref)node.props.ref.current=viewport;});while(effects.length)effects.shift()();}while(dirty);}
 function elements(fn){const values=[];visit(tree,node=>{if(fn(node))values.push(node);});return values;}
 function element(fn){const values=elements(fn);assert.ok(values.length,'element exists');return values[0];}
 settle();return {element,elements,settle,pages,sizes,viewport,storedSize:module.exports.loadSearchPageSize,rerender:patch=>{props={...props,...patch};dirty=true;settle();}};
}

test('search result controls offer 20, 100 and all, and page count follows the selected size',()=>{
 const app=mount();
 const select=app.element(node=>node.type==='select');
 assert.deepEqual(Array.from(select.props.children,child=>child.props.value),[20,40,100,0]);
 select.props.onChange({target:{value:'100'}});assert.deepEqual(app.sizes,[100]);
 assert.equal(app.element(node=>node.type==='input').props.max,12);
 app.rerender({pageSize:100});
 assert.equal(app.element(node=>node.type==='input').props.max,3);
 app.element(node=>node.props.title==='下一页').props.onClick();assert.deepEqual(app.pages,[2]);
 app.element(node=>node.type==='input').props.onChange({target:{value:'99'}});assert.equal(app.pages.at(-1),3);
});

test('all results stay on one scrollable page with a bounded visible list and the last book reachable',()=>{
 const results=Array.from({length:45000},(_,i)=>result(i));
 const app=mount({pageSize:0,found:{results,total:results.length,page:1,size:results.length}});
 assert.equal(app.elements(node=>node.type==='footer').length,0);
 assert.ok(app.elements(node=>node.type==='article').length<30);
 const fullHeight=results.reduce((sum,value)=>sum+(value.hits.length?160:112),0);
 app.element(node=>node.props.className?.startsWith('results-scroll')).props.onScroll({currentTarget:{scrollTop:fullHeight-700}});app.settle();
 assert.ok(app.elements(node=>node.props['data-bid']==='b44999').length);
 assert.ok(app.elements(node=>node.type==='article').length<30);
 app.rerender({resetKey:'another query'});
 assert.equal(app.viewport.scrollTop,0);
 assert.ok(app.elements(node=>node.props['data-bid']==='b0').length);
});

test('the selected search page size survives reopening and invalid values keep the existing default',()=>{
 for(const value of ['0','20','100'])assert.equal(mount({},value).storedSize(),Number(value));
 for(const value of [null,'','all','500','-1'])assert.equal(mount({},value).storedSize(),40);
});

test('folded banter notice toggles between real hits and folded banter hits',()=>{
 const toggled=[];
 const app=mount({
  found:{results:[result(0)],total:1,page:1,size:20,folded_banter_total:4,showing_folded_banter:false},
  onToggleFolded:v=>toggled.push(v),
 });
 const bar=app.element(node=>node.props.className==='banter-fold-bar');
 assert.ok(bar);
 app.element(node=>node.type==='button'&&node.props.children==='查看').props.onClick();
 assert.deepEqual(toggled,[true]);
 app.rerender({found:{results:[result(1)],total:4,page:1,size:20,folded_banter_total:4,showing_folded_banter:true}});
 app.element(node=>node.type==='button'&&node.props.children==='返回正式结果').props.onClick();
 assert.deepEqual(toggled,[true,false]);
});

test('sort selector and semantic indicators render and trigger callbacks cleanly',()=>{
 const sorts=[];
 const app=mount({
  found:{results:[result(0)],total:1,page:1,size:20,semantic_used:true,semantic_error:'模型提示'},
  sort:'relevance',
  onSort:v=>sorts.push(v),
 });
 const sortSel=app.element(node=>node.type==='select'&&node.props['aria-label']==='结果排序');
 sortSel.props.onChange({target:{value:'wc_desc'}});
 assert.deepEqual(sorts,['wc_desc']);
 assert.ok(app.element(node=>node.props.className==='semantic-tag'));
 assert.ok(app.element(node=>node.props.className==='semantic-notice'));
});
