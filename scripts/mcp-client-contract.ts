import {strict as assert} from 'node:assert';
import {control,type Control} from '../backend/mcp/control';
import {PROTOCOLS} from '../backend/mcp/protocol';
import type {ProviderBridge} from '../backend/providers/native-transform';

export function verifyMcpClient(bridge:ProviderBridge){
  const cases:Control[]=[{kind:'start',version:'2.0.0'},{kind:'cancel',id:33},{kind:'cancel',id:4,caller:true}];
  for(const protocol of [...PROTOCOLS,'unknown',''])cases.push({kind:'ready',protocol});
  for(const method of ['','ping','roots/list','sampling/createMessage','notifications/tools/list_changed','other/工具'])
    for(const identified of [true,false])cases.push({kind:'incoming',method,identified});
  for(const page of [1,19,20])for(const more of [true,false])for(const repeated of [true,false])
    cases.push({kind:'page',page,more,repeated});
  for(const c of cases)assert.deepEqual(control(c,bridge),control(c));
  return cases.length;
}
