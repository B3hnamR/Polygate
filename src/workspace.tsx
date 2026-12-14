import {useEffect, useRef, useState} from 'react';
import {ArrowRight, Check, Search, Keyboard} from 'lucide-react';
import {Dialog} from './mcp';
import {Button, type Snapshot} from './ui';

export function recall(key:string) {
  try { return localStorage.getItem('polygate-'+key) || ''; } catch { return ''; }
}
export function remember(key:string,value:string) {
  try { localStorage.setItem('polygate-'+key,value); } catch { /* Private session */ }
}
export function useWorkspaceTab<T extends string>(key:string, initial:T, tabs:{name:T}[]) {
  const [tab,setTab]=useState<T>(()=>tabs.find(t=>t.name===recall(key))?.name || initial);
  useEffect(()=>{remember(key,tab);window.scrollTo(0,0);},[key,tab]);
  return [tab,setTab] as const;
}
