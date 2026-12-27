import {useState} from 'react';
import '../performance-charts.css';

export type Minute={time:number;requests:number;speed:number|null;latency:number|null};
const clock=(time:number)=>new Date(time).toLocaleTimeString([],{hour:'2-digit',minute:'2-digit'});

export function PerformanceCharts({samples}:{samples:Minute[]}) {
  const [picked,pick]=useState<number|null>(null);
  if(!samples.length)return null;
  const last=samples.length-1;
  const index=samples.findIndex(row=>row.time===picked);
  const current=index<0?last:index;
  const selected=samples[current];
  const describe=(row:Minute)=>clock(row.time)+' · '+row.requests+' successful requests · '+
    (row.speed===null?'No speed sample':row.speed+' tokens/s')+' · '+(row.latency===null?'No latency sample':row.latency+' ms');
  return <section className="traffic-chart performance" aria-label="Live performance">
    <div className="setup-title"><h2>Live performance</h2><span className="subtle">Last 30 minutes · updates every 10 seconds</span></div>
    <div className="performance-pair">
      {(['speed','latency'] as const).map(key=>{
        const peak=Math.max(0,...samples.map(row=>row[key]??0));
        const metric=key==='speed'?'Output speed':'Average latency';
        const value=selected[key];
        return <div key={key} className={'trend '+key}>
          <div className="setup-title"><span>{metric}</span><strong>{value===null?'—':value.toLocaleString()+(key==='speed'?' tokens/s':' ms')}</strong></div>
          <div className="trend-bars" onMouseLeave={()=>pick(null)}>
            {samples.map((row,i)=><div key={row.time} title={describe(row)} data-active={current===i}
              onMouseEnter={()=>pick(row.time)} onClick={()=>pick(row.time)}>
              <i data-empty={row[key]===null} style={{height:row[key]===null?'2px':Math.max(4,100*row[key]/(peak||1))+'%'}}/>
            </div>)}
          </div>
          <div className="traffic-labels"><span>{clock(samples[0].time)}</span><span>{peak?'Peak '+peak.toLocaleString():'—'}</span><span>Now</span></div>
        </div>;
      })}
    </div>
    <div className="trend-time"><span>{clock(selected.time)} · {selected.requests} successful {selected.requests===1?'request':'requests'}</span>
      <input type="range" min={0} max={last} value={current} aria-label="Inspect performance by minute" aria-valuetext={describe(selected)}
        onChange={event=>pick(samples[Number(event.target.value)].time)}/>
      <button className="text-button" disabled={picked===null} onClick={()=>pick(null)}>Latest</button>
    </div>
    <p className="subtle">Speed uses output tokens per second of total request time. Dashes indicate no sample.</p>
  </section>;
}
