import {createHmac,timingSafeEqual} from 'node:crypto';

export type SessionBridge=(key:Buffer,input:Buffer,output:Buffer)=>number;
type Request={op:'issue',expires:number,epoch:number}|{op:'check',now:number,epoch:number,value:string};
const format=/^\d{1,20}\.\d{1,20}\.[a-f0-9]{64}$/;

function call(bridge:SessionBridge,key:Buffer,request:Request){
  const out=Buffer.alloc(128);
  const size=bridge(key,Buffer.from(JSON.stringify(request)),out);
  if(!Number.isSafeInteger(size)||size<=0||size>out.length)return '';
  return out.toString('utf8',0,size);
}

export function issueSession(key:Buffer,expires:number,epoch:number,bridge?:SessionBridge){
  const body=expires+'.'+epoch;
  if(!bridge)return body+'.'+createHmac('sha256',key).update(body).digest('hex');
  const value=call(bridge,key,{op:'issue',expires,epoch});
  if(!format.test(value)||!value.startsWith(body+'.'))throw Error('Dashboard session unavailable');
  return value;
}

export function checkSession(key:Buffer,value:string,now:number,epoch:number,bridge?:SessionBridge){
  if(!format.test(value))return false;
  if(bridge){
    try{return call(bridge,key,{op:'check',now,epoch,value})==='true';}
    catch{return false;}
  }
  const expires=Number(value.split('.',1)[0]);
  if(!Number.isSafeInteger(expires)||expires<=now)return false;
  const expected=Buffer.from(issueSession(key,expires,epoch));
  const supplied=Buffer.from(value);
  return supplied.length===expected.length&&timingSafeEqual(supplied,expected);
}
