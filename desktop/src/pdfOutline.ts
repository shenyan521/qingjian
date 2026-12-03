import type {PdfOutline} from './PdfReader';

/** Optional PDF outlines must not prevent an otherwise readable PDF from opening. */
export async function readPdfOutline(pdf:any):Promise<PdfOutline[]> {
 const items:PdfOutline[]=[];
 const outline=await pdf.getOutline().catch(()=>[]);
 async function collect(entries:any[],depth=0):Promise<void>{
  for(const entry of entries||[]){
   try{
    const destination=typeof entry.dest==='string'?await pdf.getDestination(entry.dest):entry.dest;
    if(destination?.[0]!=null){
     const page=typeof destination[0]==='number'?destination[0]:await pdf.getPageIndex(destination[0]);
     if(Number.isInteger(page)&&page>=0)items.push({title:entry.title||'未命名章节',page,depth});
    }
   }catch{/* Keep later entries and child destinations when one bookmark is damaged. */}
   await collect(entry.items,depth+1);
  }
 }
 await collect(outline||[]);
 return items;
}
