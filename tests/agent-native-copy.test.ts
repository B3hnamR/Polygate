import {test,expect} from 'bun:test';
import {saveNativeCopy,readNativeCopy} from '../backend/agent-native-copy';
import {createHash} from 'node:crypto';

const root=process.cwd();
test('copy adapter preserves empty and binary data and validates each reply',()=>{
  for(const bytes of [Buffer.alloc(0),Buffer.from([255,0,13,10])]){
    const id=createHash('sha256').update(bytes).digest('hex');
    const copy=(input:Buffer,data:Buffer,out:Buffer)=>{
      const req=JSON.parse(input.toString());
      expect(req.root).toBe(root);
      if(req.action==='save'){expect(data).toEqual(bytes);return out.write(id);}
      expect(req.id).toBe(id);
      if(req.action==='size')return bytes.length;
      expect(req.action).toBe('read');
      return bytes.copy(out);
    };
    expect(saveNativeCopy(copy,root,bytes)).toBe(id);
    expect(readNativeCopy(copy,root,id)).toEqual(bytes);
    expect(()=>readNativeCopy(input=>JSON.parse(input.toString()).action==='size'?bytes.length:-1,root,id)).toThrow('checksum');
    expect(()=>readNativeCopy(()=>-1,root,id)).toThrow('unavailable');
    expect(()=>saveNativeCopy(()=>64,root,bytes)).toThrow('checksum');
  }
});
