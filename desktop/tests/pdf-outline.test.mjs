import {test} from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import vm from 'node:vm';
import {transformSync} from 'esbuild';
const module={exports:{}};
vm.runInNewContext(transformSync(fs.readFileSync(new URL('../src/pdfOutline.ts',import.meta.url),'utf8'),{loader:'ts',format:'cjs'}).code,{module,exports:module.exports,Number});
const {readPdfOutline}=module.exports;

test('an unreadable optional PDF outline does not reject the readable document',async()=>{
 const outline=await readPdfOutline({getOutline:async()=>{throw new Error('damaged outline');}});
 assert.equal(outline.length,0);
});

test('a bad PDF bookmark does not discard its valid children or later bookmarks',async()=>{
 const outline=await readPdfOutline({
  getOutline:async()=>[{title:'坏项',dest:'bad',items:[{title:'子项',dest:[2]}]},{title:'后项',dest:[{num:3}]}],
  getDestination:async()=>{throw new Error('bad destination');},getPageIndex:async()=>4,
 });
 assert.deepEqual(Array.from(outline,x=>[x.title,x.page,x.depth]),[['子项',2,1],['后项',4,0]]);
});
