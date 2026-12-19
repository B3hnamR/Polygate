import {requestSignal} from '../cancel';
import type {ProviderBridge} from '../providers/native-transform';
import type {Channel} from './channels';
import {control} from './control';
import {pendingQueue} from './pending';
import {RpcError,type Msg} from './types';

type Waiter={
  resolve:(value:any)=>void;
  reject:(error:unknown)=>void;
  detach:()=>void;
  abort:AbortController;
  timeout:number;
};

const now=()=>Math.floor(performance.now());

// One wake-up per connection. Only promise callbacks and cancellation signals
// are retained here. The queue owns identity, ordering and one-shot settlement.
export class Requests{
  private readonly queue;
  private readonly waiters=new Map<number,Waiter>();
  private timer?:ReturnType<typeof setTimeout>;
  private closed=false;
  constructor(private channel:Channel,private bridge?:ProviderBridge){
    this.queue=pendingQueue(bridge);
  }
  private arm(){
    clearTimeout(this.timer);
    const due=this.queue.next();
    if(!due)return;
    const [deadline,id]=due;
    if(!this.waiters.has(id))throw Error('MCP request tracking lost synchronization.');
    this.timer=setTimeout(()=>{
      try{
        if(now()<deadline){this.arm();return;}
        const waiter=this.waiters.get(id);
        if(waiter)this.cancel(id,new Error('No answer within '+Math.round(waiter.timeout/1000)+' s'));
      }catch{this.channel.onClose?.('MCP request tracking failed');}
    },Math.max(0,deadline-now()));
  }
  private take(id:number){
    const waiter=this.waiters.get(id);
    if(!waiter)return;
    try{
      if(!this.queue.settle(id))throw Error('MCP request already settled.');
      this.waiters.delete(id);
      waiter.detach();
      this.arm();
      return waiter;
    }catch(error){
      waiter.reject(error);
      this.channel.onClose?.('MCP request tracking failed');
    }
  }
  private cancel(id:number,reason:unknown,caller=false){
    const waiter=this.take(id);
    if(!waiter)return;
    waiter.reject(reason);
    waiter.abort.abort(reason);
    void Promise.resolve().then(()=>{
      if(!this.closed)return this.channel.send(control({kind:'cancel',id,caller},this.bridge));
    }).catch(()=>{});
  }
  receive(m:Msg){
    if(typeof m.id!=='number')return;
    const waiter=this.take(m.id);
    if(!waiter)return;
    if(m.error)waiter.reject(new RpcError(m.error.message||'The server reported an error',m.error.code));
    else waiter.resolve(m.result);
  }
  send(method:string,params:any,timeout:number,signal=requestSignal()):Promise<any>{
    if(this.closed)return Promise.reject(Error('Disconnected'));
    if(signal?.aborted)return Promise.reject(signal.reason);
    return new Promise((resolve,reject)=>{
      const abort=new AbortController();
      const id=this.queue.begin(now()+Math.ceil(timeout));
      const cancel=()=>this.cancel(id,signal?.reason,true);
      const detach=()=>signal?.removeEventListener('abort',cancel);
      this.waiters.set(id,{resolve,reject,abort,detach,timeout});
      signal?.addEventListener('abort',cancel,{once:true});
      try{
        this.arm();
        // Initialization can return a session after close. Retain a deadline
        // so the transport can delete the session without waiting forever.
        const transport=method==='initialize'?AbortSignal.any([abort.signal,AbortSignal.timeout(timeout)]):abort.signal;
        this.channel.send({jsonrpc:'2.0',id,method,params},transport).catch(error=>this.take(id)?.reject(error));
      }catch(error){this.take(id)?.reject(error);}
    });
  }
  close(error:Error){
    if(this.closed)return;
    this.closed=true;
    clearTimeout(this.timer);
    for(const waiter of this.waiters.values()){
      waiter.detach();
      waiter.reject(error);
    }
    this.waiters.clear();
    this.queue.close();
  }
}
