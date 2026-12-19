export type Msg = { jsonrpc: '2.0'; id?: string | number | null; method?: string; params?: any; result?: any; error?: { code: number; message: string; data?: unknown } };
export type McpTool = { name: string; title?: string; description?: string; inputSchema?: any; outputSchema?: any; annotations?: any };
export class RpcError extends Error { constructor(message: string, public code: number) { super(message); } }
export class SessionExpired extends Error { constructor() { super('The server ended the session'); } }
