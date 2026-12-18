type Pair = {input:number; output:number};
export type Evidence = {
  estimated:number; characters:number; reported:Pair;
  terminal?:Pair; refused?:Partial<Pair>;
};
type Hold = {amount:number; settle:(tokens:number, evidence?:Evidence)=>void};
type Active = Hold & {input:number; model:string; route:string};
type Counters = {prompt_tokens?:unknown; input_tokens?:unknown; completion_tokens?:unknown; output_tokens?:unknown};
const counter = (v:unknown) => typeof v==='number' && Number.isSafeInteger(v) && v>=0 ? v : undefined;
const rounded = (v:unknown) => typeof v==='number' && v>=0 ? counter(Math.ceil(v)) : undefined;

export function debit(e:Evidence):Pair {
  return {
    input:e.refused?.input ?? e.terminal?.input ?? Math.max(e.estimated,e.reported.input),
    output:e.refused?.output ?? e.terminal?.output ?? Math.max(Math.ceil(e.characters/4),e.reported.output),
  };
}

// A provider may produce several independent generations in a single request.
// Only the current generation can consume a reservation.
export class AttemptUsage {
  private active?: Active;
  private characters=0;
  private reported:Pair={input:0,output:0};
  private terminal?:Pair;
  complete=false;
  input=0;
  output=0;
  readonly spent:(Pair & {model:string;route:string})[]=[];

  begin(hold:Hold,input:number,model:string,route:string) {
    if (this.active) {
      hold.settle(0);
      throw new Error('Previous token reservation is still active');
    }
    this.active={...hold,input:counter(input)??hold.amount,model,route};
    this.characters=0;
    this.reported={input:0,output:0};
    this.terminal=undefined;
    this.complete=false;
  }

  delta(d:any) {
    if (!this.active || !d) return;
    const add=(text:unknown)=>{
      if (typeof text==='string') this.characters+=JSON.stringify(text).length-2;
    };
    add(d.content);
    add(d.reasoning_content);
    add(d.reasoning);
    add(d.function_call?.arguments);
    if (Array.isArray(d.tool_calls)) for (const call of d.tool_calls) add(call?.function?.arguments);
  }

  observe(usage:Counters|undefined,ended:boolean) {
    if (!ended) this.terminal=undefined;
    if (!this.active || !usage) return;
    const input=rounded(usage.prompt_tokens);
    const output=rounded(usage.completion_tokens);
    this.reported.input=Math.max(this.reported.input,input??0);
    this.reported.output=Math.max(this.reported.output,output??0);
    this.terminal=ended && input!==undefined && output!==undefined ? {input,output} : undefined;
  }

  get exceeded() {
    return !!this.active && Math.max(this.active.input,this.reported.input)
      +Math.max(Math.ceil(this.characters/4),this.reported.output)>this.active.amount;
  }

  refuse(text:string) {
    if (!this.active) return;
    let usage;
    try { usage=JSON.parse(text)?.usage; } catch { /* use estimates */ }
    this.settle(usage);
  }

  readonly settle=(raw?:unknown)=>{
    const usage=raw && typeof raw==='object' ? raw as Counters : undefined;
    const hold=this.active;
    if (!hold) return;
    this.active=undefined;
    const evidence:Evidence={
      estimated:hold.input,characters:this.characters,reported:this.reported,
      terminal:this.complete ? this.terminal : undefined,
      refused:usage ? {
        input:counter(usage.prompt_tokens)??counter(usage.input_tokens),
        output:counter(usage.completion_tokens)??counter(usage.output_tokens),
      } : undefined,
    };
    const {input,output}=debit(evidence);
    hold.settle(Math.min(Number.MAX_SAFE_INTEGER,input+output),evidence);
    this.input+=input;
    this.output+=output;
    if(input||output)this.spent.push({model:hold.model,route:hold.route,input,output});
  };
}
