import {test} from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import vm from 'node:vm';
import {transformSync} from 'esbuild';

const source=transformSync(fs.readFileSync(new URL('../src/readingProgressStore.ts',import.meta.url),'utf8'),{loader:'ts',format:'cjs'}).code;
function store(api,initial=[],readingMode=false){
 const values=new Map([['qingjian.progress.pending',JSON.stringify(initial)]]),module={exports:{}};
 vm.runInNewContext(source,{module,exports:module.exports,require:()=>({api,readingMode}),Date,JSON,Map,Promise,Number,Math,structuredClone,
  localStorage:{getItem:key=>values.get(key),setItem:(key,value)=>values.set(key,value)}});
 return {api:module.exports,values};
}
const tick=()=>new Promise(setImmediate);

test('progress writes are serialized and an old acknowledgement keeps the newest cached position',async()=>{
 const requests=[],resolvers=[];
 const s=store((route,entry)=>{requests.push(entry);return new Promise(resolve=>resolvers.push(resolve));});
 const first=s.api.saveReadingProgress('b0',{page:1});
 const second=s.api.saveReadingProgress('b0',{page:9});
 await tick();assert.equal(requests.length,1);
 assert.equal(JSON.parse(s.values.get('qingjian.progress.pending'))[0].progress.page,9);
 resolvers.shift()({ok:true});await first;await tick();
 assert.equal(requests.length,2);
 assert.equal(JSON.parse(s.values.get('qingjian.progress.pending'))[0].progress.page,9);
 assert.ok(requests[1].progress._client_revision>requests[0].progress._client_revision);
 resolvers.shift()({ok:true});await second;await tick();
 assert.deepEqual(JSON.parse(s.values.get('qingjian.progress.pending')),[]);
});

test('pending position survives a failed write and is replayed after reopening',async()=>{
 const first=store(async()=>{throw new Error('offline');});
 await assert.rejects(first.api.saveReadingProgress('b0',{page:12,bookmarks:[{page:4}]}));
 const pending=JSON.parse(first.values.get('qingjian.progress.pending'));
 const requests=[],reopened=store(async(route,entry)=>{requests.push(entry);return {ok:true};},pending);
 assert.equal(reopened.api.readingProgress('b0',{}).page,12);
 await reopened.api.flushReadingProgress();await tick();
 assert.equal(requests[0].progress.page,12);
 assert.equal(requests[0].progress.bookmarks[0].page,4);
 assert.deepEqual(JSON.parse(reopened.values.get('qingjian.progress.pending')),[]);
});

test('window-close save uses keepalive while retaining the latest revision',async()=>{
 let keepalive=false;
 const s=store(async(route,entry,signal,alive)=>{keepalive=alive;assert.equal(entry.progress.page,5);return {ok:true};});
 await s.api.saveReadingProgress('b0',{page:5},true);
 assert.equal(keepalive,true);
 assert.deepEqual(JSON.parse(s.values.get('qingjian.progress.pending')),[]);
});

test('reader mode neither restores nor writes browser reading history',async()=>{
 const old=[{bid:'library-book',progress:{page:100}}],requests=[];
 const s=store(async(route,entry)=>{requests.push(entry);return {ok:true};},old,true);
 assert.equal(s.api.readingProgress('library-book',{}).page,undefined);
 await s.api.saveReadingProgress('reader-1',{page:7});
 await s.api.flushReadingProgress();
 assert.equal(requests[0].progress.page,7);
 assert.deepEqual(JSON.parse(s.values.get('qingjian.progress.pending')),old);
});

test('opening saved progress advances the client clock before saving a newer position',async()=>{
 const writes=[],future=Date.now()+86_400_000;
 const s=store(async(route,entry)=>{writes.push(entry);return {ok:true};});
 s.api.readingProgress('b0',{page:3,_client_revision:future});
 await s.api.saveReadingProgress('b0',{page:20});
 assert.ok(writes[0].progress._client_revision>future);
 assert.equal(writes[0].progress.page,20);
});
