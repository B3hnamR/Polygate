import {transform,type ProviderBridge} from './providers/native-transform';

export function byteDiff(file: string, before: Buffer, after: Buffer, bridge?:ProviderBridge):{additions:number;deletions:number;patch:string} {
  if (before.includes(0) || after.includes(0)) return { additions: 0, deletions: 0, patch: 'Binary file changed.' };
  if (before.length + after.length > 2 * 1024 * 1024) return { additions: 0, deletions: 0, patch: 'The file is too large to display a patch. Its exact bytes are backed up.' };
  const old = before.toString('utf8'), next = after.toString('utf8');
  if (bridge) {
    const invalid=()=>Error('Invalid native Agent patch.');
    const result=transform({file,before:old,after:next},bridge,invalid);
    if(typeof result?.patch!=='string'||[result.additions,result.deletions].some(n=>!Number.isSafeInteger(n)||n<0))throw invalid();
    return {additions:result.additions,deletions:result.deletions,patch:result.patch.slice(0,200000)};
  }
  if (old === next) return { additions: 0, deletions: 0, patch: '' };
  const a = old.match(/[^\n]*\n|[^\n]+$/g) || [], b = next.match(/[^\n]*\n|[^\n]+$/g) || [];
  let start = 0, end = 0;
  while (start < a.length && start < b.length && a[start] === b[start]) start++;
  while (end < a.length - start && end < b.length - start && a[a.length - 1 - end] === b[b.length - 1 - end]) end++;
  const x = a.slice(start, a.length - end), y = b.slice(start, b.length - end);
  const rows = x.length + 1, cols = y.length + 1;
  const lcs = rows * cols <= 1_000_000 ? new Uint32Array(rows * cols) : undefined;
  if (lcs) for (let i = x.length - 1; i >= 0; i--) for (let j = y.length - 1; j >= 0; j--) lcs[i * cols + j] = x[i] === y[j] ? 1 + lcs[(i + 1) * cols + j + 1] : Math.max(lcs[(i + 1) * cols + j], lcs[i * cols + j + 1]);
  const lines = a.slice(Math.max(0, start - 3), start).map(l => ' ' + l);
  let i = 0, j = 0, additions = 0, deletions = 0;
  while (i < x.length || j < y.length) {
    if (i < x.length && j < y.length && x[i] === y[j]) { lines.push(' ' + x[i++]); j++; }
    else if (j < y.length && (i === x.length || (lcs && lcs[i * cols + j + 1] > lcs[(i + 1) * cols + j]))) { lines.push('+' + y[j++]); additions++; }
    else { lines.push('-' + x[i++]); deletions++; }
  }
  lines.push(...a.slice(a.length - end, a.length - end + Math.min(end, 3)).map(l => ' ' + l));
  const oldCount = x.length + Math.min(start, 3) + Math.min(end, 3), newCount = y.length + Math.min(start, 3) + Math.min(end, 3);
  return { additions, deletions, patch: (`--- a/${file}\n+++ b/${file}\n@@ -${oldCount ? Math.max(0, start - 3) + 1 : 0},${oldCount} +${newCount ? Math.max(0, start - 3) + 1 : 0},${newCount} @@\n` + lines.map(l => l.endsWith('\n') ? l : l + '\n\\ No newline at end of file\n').join('')).slice(0, 200000) };
}
