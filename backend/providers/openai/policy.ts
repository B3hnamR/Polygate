export function referenceLimit(requested:number,ceiling:number,retry:number){
  if(!Number.isFinite(requested)||requested<=0||!Number.isFinite(ceiling)||ceiling<0)return 0;
  const lower=ceiling>0&&ceiling<requested;
  if(!retry)return lower?ceiling:0;
  const next=lower?ceiling:Math.min(8192,requested-1);
  return next>=256&&next<requested?next:0;
}
