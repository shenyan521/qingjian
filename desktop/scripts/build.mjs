import {build as viteBuild} from 'vite';
import {build} from 'esbuild';
import {mkdir,cp} from 'node:fs/promises';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
const root=path.resolve(path.dirname(fileURLToPath(import.meta.url)),'..');
for(const folder of ['cmaps','standard_fonts','wasm'])await cp(path.join(root,'node_modules/pdfjs-dist',folder),path.join(root,'public/pdfjs',folder),{recursive:true});
await viteBuild({root,base:'./',build:{outDir:'dist',emptyOutDir:true}});
await mkdir(path.join(root,'reader-dist'),{recursive:true});
for(const [input,output] of [['main.ts','reader.js'],['reader.css','reader.css']]){
 await build({entryPoints:[path.join(root,'../vendor/yuyue/reader/src',input)],outfile:path.join(root,'reader-dist',output),bundle:true,minify:true,target:'es2020',format:'iife',legalComments:'eof'});
}
await build({entryPoints:[path.join(root,'src/readerHost.js')],outfile:path.join(root,'reader-dist/reader-host.js'),bundle:true,minify:true,target:'es2020',format:'iife'});
