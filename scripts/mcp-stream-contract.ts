import {strict as assert} from 'node:assert';
import {openStream,type StreamBridge} from '../backend/mcp/stream';

export function verifyMcpStreams(bridge:StreamBridge){
  let count=0;
  for(const [kind,text,expected] of [
    ['sse','\ufeffevent: endpoint\r\ndata: /工具\r\n\r\ndata: 🌊\ndata:b\n\nunfinished',
      [{event:'endpoint',data:'/工具'},{event:'message',data:'🌊\nb'}]],
    ['stdio',' \n hello 工具 \r\n{"n":1}\nunfinished',['hello 工具','{"n":1}']],
  ] as const){
    const bytes=Buffer.from(text);
    for(let i=0;i<=bytes.length;i++){
      const d=openStream(kind,bridge);
      try{
        const frames=[...d.feed(bytes.subarray(0,i)),...d.feed(bytes.subarray(i))];
        assert.deepEqual(frames,expected);
        count++;
      }finally{d.close();}
    }
  }
  const a=openStream('stdio',bridge),b=openStream('stdio',bridge);
  try{
    assert.deepEqual(a.feed(Buffer.from('a')),[]);
    assert.deepEqual(b.feed(Buffer.from('b\n')),['b']);
    assert.deepEqual(a.feed(Buffer.from('c\n')),['ac']);
    count++;
  }finally{a.close();b.close();}
  return count;
}
