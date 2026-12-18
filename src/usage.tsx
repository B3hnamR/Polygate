import {recall,remember} from './workspace';
import {Download} from 'lucide-react';
import {useState,useEffect} from 'react';
import {Button,usePoll,compact,ms} from './ui';
// Usage over time. The request log keeps a week; the daily summary behind this page keeps 400 days (days are UTC days).
type Group={name:string;requests:number;errors:number;tokens:number;avgMs:number;daily:number[]};
type Usage={days:number;daily:{day:number;requests:number;errors:number;input:number;output:number}[];models:Group[];routes:Group[];keys?:Group[];accounts?:Group[];totals:{requests:number;errors:number;input:number;output:number;activeDays:number;busiestDay:number;busiestRequests:number}};
// What the table can be grouped by: the toggle's label and the first column's heading. Keys shows each client key, the agent's included.
const GROUPS={models:['Models','Model'],routes:['Routes','Route'],keys:['Keys','Client key'],accounts:['Z.ai accounts','Z.ai account']} as const;
const RANGES=[[7,'7 days'],[30,'30 days'],[90,'90 days'],[365,'1 year']] as const;
const LIVE_RANGES=['1h','6h','24h'] as const;
const date=(t:number,long=false)=>new Date(t).toLocaleDateString([],long?{weekday:'short',day:'numeric',month:'short',year:'numeric',timeZone:'UTC'}:{day:'numeric',month:'short',timeZone:'UTC'});
const Spark=({values}:{values:number[]})=>{const peak=Math.max(1,...values);const w=96,h=22;const step=values.length>1?w/(values.length-1):w;
  return <svg className="spark" width={w} height={h} viewBox={`0 0 ${w} ${h}`} aria-hidden="true"><polyline fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinejoin="round" points={values.map((v,i)=>`${(i*step).toFixed(1)},${(h-2-(v/peak)*(h-4)).toFixed(1)}`).join(' ')}/></svg>;};
export function UsagePage(){
  const [days,setDays]=useState<number>(()=>[7,30,90,365].includes(+recall('usage-days'))?+recall('usage-days'):30);const [liveRange,setLiveRange]=useState<'1h'|'6h'|'24h'>(()=>recall('usage-window')==='1h'?'1h':recall('usage-window')==='6h'?'6h':'24h');
  useEffect(()=>{remember('usage-days',String(days));remember('usage-window',liveRange);},[days,liveRange]);
  const [by,setBy]=useState<'models'|'routes'|'keys'|'accounts'>('models');const [metric,setMetric]=useState<'requests'|'tokens'>('requests');
  const {data,error}=usePoll<Usage>(`/admin/usage?days=${days}`,30000);
  const {data:live}=usePoll<any>(`/admin/metrics?range=${liveRange}`,10000);
  if(!data)return <section className="section-block"><p className="muted" style={{padding:'18px'}}>{error||'Loading…'}</p></section>;
  const value=(d:Usage['daily'][number])=>metric==='requests'?d.requests:d.input+d.output;const peak=Math.max(1,...data.daily.map(value));const t=data.totals;
  const rows=data[by]||[];const top=Math.max(1,...rows.map(r=>r.requests));
  const exportCsv=()=>{
    const header='Date (UTC),Requests,Failed,Input tokens,Output tokens';
    const body=data.daily.map(d=>[new Date(d.day).toISOString().slice(0,10),d.requests,d.errors,d.input,d.output].join(','));
    const blob=new Blob([[header,...body].join('\n')],{type:'text/csv'});
    const url=URL.createObjectURL(blob);const a=document.createElement('a');a.href=url;a.download=`polygate-usage-${data.days}d.csv`;a.click();URL.revokeObjectURL(url);
  };
  return <div className="usage-page">
    {live&&live.requests!==undefined&&<section className="section-block"><div className="section-top"><div><h2>Live breakdown ({liveRange})</h2><p className="subtle">Latency percentiles, throughput, and window totals.</p></div>
      <div className="usage-controls"><div className="usage-range" role="group" aria-label="Live range">{LIVE_RANGES.map(r=><Button key={r} variant={r===liveRange?'primary':''} onClick={()=>setLiveRange(r)}>{r}</Button>)}</div></div></div>
      <div className="metric-line"><div><span>Requests</span><strong>{compact(live.requests||0)}</strong></div><div><span>Success rate</span><strong data-tone={live.successRate==null?'neutral':live.successRate===0?'failure':live.errors===0?'success':'neutral'}>{live.successRate!==null&&live.successRate!==undefined?`${live.successRate}%`:'-'}</strong></div><div><span>p50 / p95 / p99</span><strong className="mono">{ms(live.p50||0)} / {ms(live.p95||0)} / {ms(live.p99||0)}</strong></div><div><span>Tokens</span><strong>{compact((live.inputTokens||0)+(live.outputTokens||0))}</strong></div></div>
    </section>}
    <section className="section-block usage-history">
      <div className="section-top usage-history-head">
        <div className="usage-history-title"><h2>Usage over time</h2><p className="subtle">Daily totals in UTC · 400 days of history</p></div>
        <div className="usage-range history-range" role="group" aria-label="Range">
          {RANGES.map(([n,l])=><Button key={n} aria-pressed={n===days} variant={n===days?'primary':''} onClick={()=>setDays(n)}>{l}</Button>)}
        </div>
        <Button className="usage-export" onClick={exportCsv}><Download size={15}/>Export CSV</Button>
      </div>
      <div className="metric-line"><div><span>Requests</span><strong>{compact(t.requests)}</strong></div><div><span>Failed</span><strong data-tone={t.errors?'failure':'neutral'}>{compact(t.errors)}</strong></div><div><span>Tokens</span><strong>{compact(t.input+t.output)}</strong></div><div><span>Active days</span><strong>{t.activeDays} of {data.days}</strong></div><div><span>Busiest day</span><strong>{t.busiestDay?date(t.busiestDay):'-'}</strong><small>{t.busiestDay?`${t.busiestRequests} requests`:''}</small></div></div>
      <div className="usage-chart-head"><div className="usage-range" role="group" aria-label="Chart shows">{(['requests','tokens'] as const).map(m=><Button key={m} variant={m===metric?'primary':''} onClick={()=>setMetric(m)}>{m==='requests'?'Requests':'Tokens'}</Button>)}</div><span className="subtle">Tallest day: {compact(peak===1&&!t.requests?0:peak)} {metric}</span></div>
      {t.requests?<><div className="hour-bars usage-bars" style={{gap:data.days>=180?0:data.days>=60?1:2}} role="img" aria-label={`${metric} per day over the last ${data.days} days`}>{data.daily.map(d=><div key={d.day} title={`${date(d.day,true)} · ${d.requests} requests, ${d.errors} failed, ${compact(d.input+d.output)} tokens`}><i className={d.errors&&d.errors*2>=d.requests?'bad':''} style={{height:value(d)?Math.max(3,value(d)/peak*100)+'%':'0'}}/></div>)}</div>
        <div className="usage-axis"><span>{date(data.daily[0].day)}</span><span>{date(data.daily[Math.floor(data.daily.length/2)].day)}</span><span>{date(data.daily[data.daily.length-1].day)}</span></div></>
      :<p className="muted" style={{padding:'6px 21px 20px'}}>No requests in this range yet.</p>}
      {data.daily.length>0&&<details className="disclosure usage-days"><summary>Daily values</summary><div className="table-wrap"><table><caption className="sr-only">Daily usage in UTC</caption><thead><tr><th scope="col">Day (UTC)</th><th scope="col" className="numeric">Requests</th><th scope="col" className="numeric">Failed</th><th scope="col" className="numeric">Input tokens</th><th scope="col" className="numeric">Output tokens</th></tr></thead><tbody>{data.daily.map(d=><tr key={d.day}><th scope="row">{date(d.day,true)}</th><td className="numeric">{d.requests.toLocaleString()}</td><td className="numeric">{d.errors.toLocaleString()}</td><td className="numeric">{d.input.toLocaleString()}</td><td className="numeric">{d.output.toLocaleString()}</td></tr>)}</tbody></table></div></details>}
    </section>
    <section className="section-block"><div className="section-top"><div><h2>Where it went</h2><p className="subtle">The ten busiest in this range. The line is that one's requests per day.</p></div>
      <div className="usage-range" role="group" aria-label="Group by">{(['models','routes','keys','accounts'] as const).map(g=><Button key={g} variant={g===by?'primary':''} onClick={()=>setBy(g)}>{GROUPS[g][0]}</Button>)}</div></div>
      {rows.length?<div className="table-wrap"><table><thead><tr><th>{GROUPS[by][1]}</th><th className="numeric">Requests</th><th>Share</th><th className="numeric">Tokens</th><th className="numeric">Failed</th><th className="numeric">Average</th><th>Per day</th></tr></thead>
        <tbody>{rows.map(r=><tr key={r.name}><td className="truncate" title={r.name}>{r.name}</td><td className="numeric">{r.requests.toLocaleString()}</td><td><span className="share-bar"><i style={{width:Math.max(2,r.requests/top*100)+'%'}}/></span></td><td className="numeric">{compact(r.tokens)}</td><td className="numeric">{r.errors?<span className="red">{r.errors}</span>:<span className="muted">0</span>}</td><td className="numeric mono">{ms(r.avgMs)}</td><td className="usage-spark"><Spark values={r.daily}/></td></tr>)}</tbody></table></div>
      :<p className="muted" style={{padding:'6px 21px 20px'}}>Nothing to show yet.</p>}
    </section>
  </div>;
}
