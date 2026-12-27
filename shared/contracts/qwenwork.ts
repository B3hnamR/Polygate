import type {QwenMailProvider,QwenAutoGenConfig,QwenExitSource} from './types';

export type QOptions = {
  paceMs:number; rateSeconds:number; balanceMinutes:number; refreshMinutes:number;
  loginMinutes:number; effort:string; fallback:boolean;
};

export type SignupState = 'starting' | 'waiting' | 'captcha' | 'complete' | 'failed' | 'cancelled';

export type SignupJob = {
  id: string;
  kind: 'manual' | 'autogen';
  mailProvider?: QwenMailProvider;
  state: SignupState;
  source: QwenExitSource;
  exitLabel: string;
  name: string;
  email: string;
  autoCredentials: boolean;
  message: string;
  logs: string[];
  startedAt: number;
  finishedAt: number;
  uid?: string;
};

export type QwenAutoGenStatus = 'idle' | 'running' | 'paused' | 'stopping' | 'stopped' | 'completed' | 'failed';

export type QwenAutoGenEvent = {
  id: number;
  ts: number;
  level: 'info' | 'warn' | 'error';
  message: string;
};

export type QwenAutoGenSnapshot = {
  status: QwenAutoGenStatus;
  reason: string;
  runId: string;
  config: QwenAutoGenConfig;
  counts: {
    attempts: number;
    completedAttempts: number;
    succeeded: number;
    failed: number;
    consecutiveFailures: number;
  };
  active: number;
  events: QwenAutoGenEvent[];
  startedAt: number;
  finishedAt: number;
};
