import {Search} from 'lucide-react';

export function AccountSearch({provider,query,setQuery,enabledOnly,setEnabledOnly,count,total}:{
  provider:string;query:string;setQuery:(s:string)=>void;enabledOnly:boolean;
  setEnabledOnly:(b:boolean)=>void;count:number;total:number;
}){
  if(!total)return null;
  return <div className="account-search">
    <div className="zai-filter-row">
      <div className="search"><Search size={15}/>
        <input type="search" aria-label={'Filter '+provider+' accounts'} placeholder="Filter by name, status or ID…"
          value={query} onChange={e=>setQuery(e.target.value)}/>
      </div>
      <span className="subtle" role="status">{count} of {total}</span>
    </div>
    <label><input type="checkbox" checked={enabledOnly} onChange={e=>setEnabledOnly(e.target.checked)}/> Enabled only</label>
    {(query||enabledOnly)&&<button className="text-button" onClick={()=>{setQuery('');setEnabledOnly(false);}}>Reset filters</button>}
  </div>;
}
