import {api} from './api';
import {ReaderSettings} from './readerDefaults';

let pending:Promise<unknown>=Promise.resolve();
export function saveReaderDefaults(settings:ReaderSettings):Promise<unknown> {
  const value={...settings};
  pending=pending.catch(()=>{}).then(()=>api('/api/settings',{reader:value}));
  return pending;
}

export function flushReaderDefaults():Promise<unknown>{return pending;}
