export type Level = 'info' | 'warn' | 'error';
export type LogEntry = { id: number; time: number; level: Level; source: string; message: string; detail: unknown };
