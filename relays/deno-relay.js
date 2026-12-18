// Polygate relay for Deno Deploy. Deployed by the Relays page; also usable manually (`deno run`, with RELAY_TOKEN env var).
// Like Cloudflare Workers, Deno Deploy does not expose the raw TLS cipher list OpenCode Free checks,
// so Polygate marks it `only: 'kilo'` (carries Z.ai Pool, Kilo, and custom OpenAI/Anthropic providers, not OpenCode Free).
// RELAY_TOKEN is required, so this is not an open proxy.
const BAKED_TOKEN = "__POLYGATE_RELAY_TOKEN__";
const DEFAULT_HOSTS = "*";
const hostAllowed = (allowed, h) =>
  !(/^[\d.]+$/.test(h) || h.includes(":") || h === "localhost" || /\.(localhost|local|internal|lan)$/.test(h)) &&
  allowed.some((a) => a === "*" || a === h || (a.startsWith("*.") && h.endsWith(a.slice(1))));
const IDENTITY = /^(forwarded|x-forwarded-.*|x-real-ip|true-client-ip|client-ip|cf-.*|cdn-loop|x-vercel-.*|x-nf-.*|x-amzn-.*|x-middleware-subrequest|x-invocation-id|logs-url|via|x-envoy-.*|fly-.*|x-country|x-azure-.*|x-deno-.*)$/i;
const DROP = /^(x-relay-.*|host|content-length|connection|transfer-encoding)$/i;
const json = (status, body) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json", "x-relay-runtime": "deno-deploy" } });

async function sameKey(given, required) {
  const digest = async (v) => new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(String(v ?? ""))));
  const [a, b] = await Promise.all([digest(given), digest(required)]);
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= a[i] ^ b[i];
  return diff === 0;
}

const handler = async (req) => {
  const envToken = typeof Deno !== "undefined" && Deno.env ? Deno.env.get("RELAY_TOKEN") : "";
  const required = envToken || (BAKED_TOKEN !== "__POLYGATE_RELAY_TOKEN__" ? BAKED_TOKEN : "");
  if (!required || !(await sameKey(req.headers.get("x-relay-key"), required))) {
    return json(401, { error: "Unauthorized relay request" });
  }
  if (req.headers.get("x-relay-control") === "ping") {
    const trace = await fetch("https://www.cloudflare.com/cdn-cgi/trace").then((r) => r.text()).catch(() => "");
    const egress = (trace.match(/^ip=(.+)$/m) || [])[1] || "";
    return json(200, { egress, runtime: "deno-deploy" });
  }
  const target = req.headers.get("x-relay-target");
  const path = req.headers.get("x-relay-path") || "/";
  if (!target) return json(400, { error: "Missing x-relay-target header" });
  const envAllowed = typeof Deno !== "undefined" && Deno.env ? Deno.env.get("POLYGATE_ALLOWED_HOSTS") : "";
  const allowed = String(envAllowed || DEFAULT_HOSTS)
    .split(",")
    .map((x) => x.trim().toLowerCase())
    .filter(Boolean);
  let url;
  try {
    const origin = new URL(target);
    if (
      origin.protocol !== "https:" ||
      origin.username ||
      origin.password ||
      !path.startsWith("/") ||
      path.startsWith("//") ||
      !hostAllowed(allowed, origin.hostname.toLowerCase())
    ) {
      throw new Error();
    }
    url = new URL(origin.origin + path);
  } catch {
    return json(403, { error: "Target host not allowed" });
  }
  const headers = new Headers();
  for (const [k, v] of req.headers) if (!DROP.test(k) && !IDENTITY.test(k)) headers.set(k, v);
  let upstream;
  try {
    upstream = await fetch(url, {
      method: req.method,
      headers,
      body: ["GET", "HEAD"].includes(req.method) ? undefined : req.body,
      redirect: "manual",
    });
  } catch (e) {
    return json(502, { error: String((e && e.message) || e) });
  }
  const out = new Headers(upstream.headers);
  out.delete("content-encoding");
  out.delete("content-length");
  out.set("x-relay-runtime", "deno-deploy");
  return new Response(upstream.body, { status: upstream.status, headers: out });
};
if (typeof Deno !== "undefined" && typeof Deno.serve === "function") Deno.serve(handler);
export default { fetch: handler };
