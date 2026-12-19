import {strict as assert} from 'node:assert';
import {editor} from '../backend/mcp/editor';
import type {ProviderBridge} from '../backend/providers/native-transform';

export function verifyMcpEditor(bridge:ProviderBridge){
  let count=0;
  function compare(edit:Parameters<typeof editor>[0]){
    assert.deepEqual(editor(edit,bridge),editor(edit));
    count++;
  }
  for(const raw of ['','Polygate','工具','1--A b ','demo','-A-','a'.repeat(23)+' b']){
    compare({kind:'slug',raw,taken:['demo','demo-2','polygate-tools']});
  }
  for(const name of ['demo','a','polygate','1a','a'.repeat(25)]){
    for(const previous of [undefined,'stdio','http'])for(const transport of ['stdio','http','sse','bad']){
      compare({kind:'server',name,previous,transport,taken:['demo']});
    }
  }
  for(const header of [true,false])for(const field of ['a','X-Demo','1var','A B','_ENV','*']){
    for(const masked of [true,false])for(const known of [true,false])
      compare({kind:'fields',header,rows:[['valid',false,false],[field,masked,known]]});
  }
  for(const selected of [[],['a'],['a','b']])compare({kind:'keys',selected,known:['a']});
  compare({kind:'import',rows:Array.from({length:32},(_,n)=>({
    remote:!!(n&1),event:!!(n&2),command:!!(n&4),enabled:!!(n&8),disabled:!!(n&16),
  }))});
  return count;
}
