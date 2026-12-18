export function qwenSelection<T extends {id:string}>(rows:T[],ids?:string[]){
  if(!ids?.length)return rows;
  const keep=new Set(ids);
  return rows.filter(row=>keep.has(row.id));
}
