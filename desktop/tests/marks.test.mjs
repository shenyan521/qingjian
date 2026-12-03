import {test} from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import vm from 'node:vm';
import {transformSync} from 'esbuild';

const code=transformSync(fs.readFileSync(new URL('../src/marks.ts',import.meta.url),'utf8'),{loader:'ts',format:'cjs'}).code;
const mine=()=>({v:2,uid:'user',nick:'',revision:0,books:{},comments:[],replies:[],liked:[]});

function mount(api,pending=null,storageError=false){
 const effects=[],warnings=[],storage=new Map(),module={exports:{}};
 if(pending)storage.set('qingjian.pending',JSON.stringify(pending));
 const context=vm.createContext({module,exports:module.exports,structuredClone,JSON,Map,Set,
  require:name=>name==='react'?{useState:value=>[value,()=>{}],useRef:value=>({current:value}),useEffect:fn=>effects.push(fn)}:{api,stamp:()=> '2026-12-02 12:00:00'},
  localStorage:{getItem:key=>storage.get(key)||null,setItem:(key,value)=>{if(storageError)throw new Error('QuotaExceededError');storage.set(key,value);}},
  window:{addEventListener(){},removeEventListener(){}},setTimeout:()=>1,clearTimeout(){}});
 vm.runInContext(code,context);
 const hook=module.exports.useMarks(message=>warnings.push(message),true);
 const cleanups=effects.map(effect=>effect());
 return {hook,storage,warnings,unmount:()=>cleanups.forEach(fn=>fn?.())};
}

test('stale save merges remote favorites and comments before retrying',async()=>{
 let remote=mine(),posts=0;
 const app=mount(async(route,body)=>{
  if(!body)return {mine:structuredClone(remote),agg:{books:{}},path:'test'};
  posts++;
  if(body.mine.revision!==remote.revision)return {ok:false,conflict:true,mine:structuredClone(remote)};
  remote={...structuredClone(body.mine),revision:remote.revision+1};
  return {ok:true,mine:structuredClone(remote),revision:remote.revision};
 });
 await new Promise(setImmediate);
 app.hook.like('b0','本地收藏');
 remote.revision=1;
 remote.books.b1={like:true,name:'另一客户端收藏',ts:'1'};
 remote.comments.push({cid:'c1',bid:'b1',text:'保留远端评论'});
 await app.hook.flush();
 assert.equal(posts,2);
 assert.equal(remote.revision,2);
 assert.equal(remote.books.b0.like,true);
 assert.equal(remote.books.b1.like,true);
 assert.equal(remote.comments[0].text,'保留远端评论');
 const cached=JSON.parse(app.storage.get('qingjian.pending'));
 assert.equal(cached.dirty,false);
 assert.equal(cached.mine.revision,2);
 app.unmount();
});

test('failed marks load keeps pending edits and sends no replacement save',async()=>{
 const local=mine();local.books.b0={like:true,name:'尚未保存的收藏',ts:'1'};
 let posts=0;
 const app=mount(async(route,body)=>{if(body)posts++;throw new Error('个人记录无法恢复');},{mine:local,base:mine(),dirty:true});
 await new Promise(setImmediate);
 await app.hook.flush();
 app.unmount();
 assert.equal(posts,0);
 const cached=JSON.parse(app.storage.get('qingjian.pending'));
 assert.equal(cached.dirty,true);
 assert.equal(cached.mine.books.b0.like,true);
 assert.deepEqual(app.warnings,['个人记录无法恢复']);
});

test('closing during an active marks save waits for that write and any intervening edit',async()=>{
 let remote=mine();const resolves=[],writes=[];
 const app=mount((route,body)=>{
  if(!body)return Promise.resolve({mine:structuredClone(remote),agg:{books:{}}});
  writes.push(structuredClone(body.mine));
  return new Promise(resolve=>resolves.push(()=>{remote={...structuredClone(body.mine),revision:remote.revision+1};resolve({ok:true,mine:remote});}));
 });
 await new Promise(setImmediate);
 app.hook.like('b0','甲');const first=app.hook.flush();
 app.hook.like('b1','乙');const closing=app.hook.flush();
 assert.equal(first,closing);
 let completed=false;closing.then(()=>{completed=true;});
 assert.equal(completed,false);
 resolves.shift()();await new Promise(setImmediate);
 assert.equal(writes.length,2);assert.equal(completed,false);
 resolves.shift()();await closing;
 assert.equal(remote.books.b0.like,true);assert.equal(remote.books.b1.like,true);
 assert.equal(completed,true);app.unmount();
});

test('browser cache quota does not prevent favorites from being saved to the backend',async()=>{
 let remote=mine(),posts=0;
 const app=mount(async(route,body)=>{
  if(!body)return {mine:structuredClone(remote),agg:{books:{}}};
  posts++;remote={...body.mine,revision:remote.revision+1};return {ok:true,mine:remote};
 },null,true);
 await new Promise(setImmediate);
 assert.doesNotThrow(()=>app.hook.like('b0','收藏不丢失'));
 await app.hook.flush();
 assert.equal(posts,1);assert.equal(remote.books.b0.like,true);app.unmount();
});
