import {test,expect} from 'bun:test';
import {verifyMcpPending} from '../scripts/mcp-pending-contract';
import {pendingQueue} from '../backend/mcp/pending';
import {Requests} from '../backend/mcp/requests';
import type {Msg} from '../backend/mcp/types';

test('pending state isolates simultaneous connections and orders equal deadlines by request id',()=>{
  let next=0;
  const live=new Map<number,ReturnType<typeof pendingQueue>>();
  verifyMcpPending((input,out)=>{
    const {command:c}=JSON.parse(input.toString());
    const queue=live.get(c.connection)!;
    switch(c.kind){
      case 'open':live.set(++next,pendingQueue());return out.write(String(next));
      case 'begin':return out.write(String(queue.begin(c.deadline)));
      case 'settle':return out.write(String(queue.settle(c.id)));
      case 'next':return out.write(JSON.stringify(queue.next()));
      case 'close':return out.write(String(live.delete(c.connection)));
      default:throw Error('Unknown command');
    }
  });
  expect(live.size).toBe(0);
});

function fixture(){
  const sent:Msg[]=[];
  const signals:AbortSignal[]=[];
  const requests=new Requests({
    async open(){},close(){},
    async send(msg,signal){sent.push(msg);if(signal)signals.push(signal);}
  });
  return {requests,sent,signals};
}

test('caller cancellation after send releases the pending tool without affecting another call',async()=>{
  const {requests,sent,signals}=fixture();
  const controller=new AbortController();
  const a=requests.send('tools/call',{},5000,controller.signal);
  const b=requests.send('tools/list',{},4000);
  controller.abort(Error('caller left'));
  await expect(a).rejects.toThrow('caller left');
  expect(sent[2].params).toEqual({requestId:1,reason:'Cancelled in Polygate'});
  expect(signals[0].aborted).toBe(true);
  expect(signals[1].aborted).toBe(false);
  requests.receive({jsonrpc:'2.0',id:1,result:'late'});
  requests.receive({jsonrpc:'2.0',id:'2',result:'wrong type'});
  requests.receive({jsonrpc:'2.0',id:2,result:'correct'});
  expect(await b).toBe('correct');
  expect(sent.filter(m=>m.method==='notifications/cancelled').map(m=>m.params.requestId)).toEqual([1]);
  requests.close(Error('closed'));
});

test('nearest deadline wins, then close rejects outstanding calls with no extra cancellation',async()=>{
  const {requests,sent,signals}=fixture();
  const a=requests.send('tools/list',{},2000);
  const b=requests.send('tools/call',{},15);
  await expect(b).rejects.toThrow('No answer');
  expect(signals[1].aborted).toBe(true);
  expect(sent[2].params.reason).toBe('Timed out in Polygate');
  requests.close(Error('gone'));
  await expect(a).rejects.toThrow('gone');
  await expect(requests.send('tools/list',{},1)).rejects.toThrow('Disconnected');
  expect(sent.map(m=>m.method)).toEqual(['tools/list','tools/call','notifications/cancelled']);
});

test('already cancelled calls never send and a late send failure cannot overwrite a reply',async()=>{
  const {requests,sent}=fixture();
  await expect(requests.send('tools/list',{},500,AbortSignal.abort(Error('gone')))).rejects.toThrow('gone');
  expect(sent).toHaveLength(0);
  const race=new Requests({async open(){},close(){},async send(msg){
    race.receive({jsonrpc:'2.0',id:msg.id,result:'ok'});
    throw Error('late');
  }});
  expect(await race.send('tools/list',{},500)).toBe('ok');
  race.close(Error('done'));
});
