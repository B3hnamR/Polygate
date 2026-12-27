import type {BuddyAccount} from './types';

export type WorkbuddyAccount = Pick<BuddyAccount,
  'uid'|'name'|'group'|'remark'|'paused'|'disabled'|'credits'|'total'
> & {region:string; active:number};

export type WorkbuddyHealth = {
  healthy: number;
  total: number;
  lowCredit: number;
  zeroCredit: number;
  reauth: number;
  cn: boolean;
  global: boolean;
};

export type WorkbuddyReport = {
  health: WorkbuddyHealth;
  catalog: {
    id:string; name:string; region:string; context_length:number; maxOutput:number;
    reasoning:boolean; tool_call:boolean; modalities?:{input:string[]};
    paidVariantOf:string; credits:string; promo:string; promoCredits:string;
    tier:string; vendor:string;
  }[];
};
