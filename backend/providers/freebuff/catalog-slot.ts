import {randomUUID} from 'node:crypto';
import {transform,type ProviderBridge} from '../native-transform';
import {freebuffLegacyModelDigest} from './models';
import {listableFreebuffCatalogRows,parseFreebuffModelCatalog,type FreebuffModelCatalog,type FreebuffCatalogRow} from './catalog-format';
import type {ResolvedCatalogTarget} from './catalog';

const invalid=()=>Error('Invalid native Freebuff catalog result');
type Status='empty'|'due'|'fresh';
type Command={action:'read'|'remove'|'clear'}|{action:'reserve'|'status';now:number}
  |{action:'publish';body:string;now:number}|{action:'select';requested:string;now:number};

// IDs and tokens stay outside the catalog bridge. A retired slot never publishes again.
export class CatalogSlot {
  private readonly slot=randomUUID();
  private retired=false;
  private standalone:FreebuffModelCatalog|null=null;
  private lastStale=-Infinity;

  constructor(private readonly bridge?:ProviderBridge){}

  private call(command:Command){
    if(!this.bridge||this.retired)throw invalid();
    return transform({op:'catalog',slot:this.slot,command},this.bridge,invalid);
  }

  status(now:number):Status{
    if(this.retired)return 'empty';
    if(!this.bridge)return !this.standalone?'empty':now>=this.standalone.refreshAt?'due':'fresh';
    const value=this.call({action:'status',now});
    if(!['empty','due','fresh'].includes(value))throw invalid();
    return value;
  }

  reserve(now:number):boolean{
    if(this.retired)return false;
    if(!this.bridge){
      if(now-this.lastStale<5000)return false;
      this.lastStale=now;
      return true;
    }
    const result=this.call({action:'reserve',now});
    if(typeof result!=='boolean')throw invalid();
    return result;
  }

  read():FreebuffModelCatalog|null{
    if(this.retired)return null;
    if(!this.bridge)return this.standalone;
    const value=this.call({action:'read'});
    if(value===null)return null;
    if(value?.protocol!==1||typeof value.version!=='string'||typeof value.refreshAt!=='number'
      ||typeof value.issuedAt!=='number'||!Array.isArray(value.rows)||!value.rows.length
      ||value.rows.some((row:any)=>!validRow(row)))throw invalid();
    return value;
  }

  publish(body:string,now:number):FreebuffModelCatalog|null{
    if(this.retired)return null;
    if(!this.bridge){
      let raw;
      try{raw=JSON.parse(body);}catch{raw=null;}
      const parsed=parseFreebuffModelCatalog(raw);
      this.standalone=parsed&&listableFreebuffCatalogRows(parsed,now).length?parsed:null;
      return this.standalone;
    }
    const accepted=this.call({action:'publish',body,now});
    if(typeof accepted!=='boolean')throw invalid();
    if(!accepted)return null;
    const result=this.read();
    if(!result)throw invalid();
    return result;
  }

  clear(){
    if(this.retired)return;
    if(this.bridge&&this.call({action:'clear'})!==true)throw invalid();
    this.standalone=null;
  }

  remove(){
    if(this.retired)return;
    if(this.bridge&&this.call({action:'remove'})!==true)throw invalid();
    this.retired=true;
    this.standalone=null;
  }

  select(requested:string,now:number):ResolvedCatalogTarget|null{
    if(this.retired)return null;
    if(!this.bridge)return this.standalone?referenceTarget(this.standalone,requested,now):null;
    const value=this.call({action:'select',requested,now});
    if(value===null)return null;
    if(value?.catalogMode!==true||!validRow(value.row)||value.row.handle!==value.wireModel
      ||value.row.key!==value.catalogKey||value.row.opensAt>now
      ||(value.fetchId!==undefined&&typeof value.fetchId!=='string'))throw invalid();
    return value;
  }
}

function validRow(row:any){
  return row&&['key','handle','displayName'].every(k=>typeof row[k]==='string'&&row[k])
    &&(row.opensAt===undefined||typeof row.opensAt==='number');
}

function referenceTarget(cat:FreebuffModelCatalog,requestedModel:string,now:number):ResolvedCatalogTarget|null{
  const rows = listableFreebuffCatalogRows(cat, now);
  const clean = requestedModel.trim();
  const low = clean.toLowerCase();
  const reqDigest = clean ? freebuffLegacyModelDigest(clean) : '';

  let match: FreebuffCatalogRow | undefined;
  if (clean) {
    match =
      rows.find(r => r.key === clean || r.handle === clean) ??
      rows.find(r => r.replacesKeys?.includes(clean)) ??
      rows.find(r => r.legacyDigests?.some(d => d.toLowerCase() === reqDigest)) ??
      rows.find(r => r.displayName.toLowerCase() === low);
  }
  if (!match && cat.recommendedKey) {
    match = rows.find(r => r.key === cat.recommendedKey);
  }
  if (!match && cat.fallbackKey) {
    match = rows.find(r => r.key === cat.fallbackKey);
  }
  match ??= rows.find(r => r.access === 'open') ?? rows[0];

  if (!match) {
    return null;
  }
  return {
    wireModel: match.handle,
    catalogKey: match.key,
    fetchId: cat.fetchId,
    catalogMode: true,
    row: match,
  };
}
