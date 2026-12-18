// Paid variants must be explicitly selected.
export function workbuddySelection<T extends {id:string;paidVariantOf?:unknown}>(rows:T[],ids?:string[]){
  const keep=ids?.length?new Set(ids):null;
  return rows.filter(row=>keep?keep.has(row.id):!row.paidVariantOf);
}
