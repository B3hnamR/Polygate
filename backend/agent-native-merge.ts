export type UndoBridge=(present:number,before:Buffer,after:Buffer,current:Buffer,out:Buffer)=>number;

const missing=Buffer.alloc(0);
const messages=[
  'The created or deleted file changed after the agent turn.',
  'A changed binary, non-UTF8 or large file cannot be safely merged.',
  'Git is needed to merge your edits. Nothing was undone.',
  'Your edits overlap the agent changes, or Git could not merge this file. Nothing was undone.',
];

// Rust can return either original buffer by reference, including absent files.
// Only divergent text needs an output allocation. Exact history reuses the
// current buffer for the post-turn snapshot.
export function nativeUndo(bridge:UndoBridge,before:Buffer|null,after:Buffer|null,current:Buffer|null){
  const present=(before?1:0)|(after?2:0)|(current?4:0);
  const merging=before&&after&&current&&after!==current&&before!==after
    &&Math.max(before.length,after.length,current.length)<=2*1024*1024;
  const output=Buffer.alloc(merging?before.length+current.length+2:1);
  const result=bridge(present,before??missing,after??missing,current??missing,output);
  if(result===-1)return before;
  if(result===-2)return current;
  if(Number.isInteger(result)&&result<=-3&&result>=-6)throw Error(messages[-result-3]);
  if(!merging||!Number.isSafeInteger(result)||result<0||result>output.length)
    throw Error('Invalid native undo result. Nothing was undone.');
  return Buffer.from(output.subarray(0,result));
}
