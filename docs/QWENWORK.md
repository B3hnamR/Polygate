# QwenWork account generation

PolyGate can assist a supervised QwenWork sign-up from **QwenWork → Accounts → Generate account**. Everything runs inside PolyGate: a TypeScript driver controls a local Chromium through `playwright-core`. No Python bridge, external panel or separate service is required for this feature.

## What happens

1. **Reserve an exit.** Choose Direct, the verified proxy pool, Psiphon, Surfshark or a pinned proxy. The exit is verified against `https://qwenwork.ai/` (real app HTML, valid TLS) before anything else; a blocked or hijacked page fails the job instead of leaking the real IP. Pool proxies come from the Z.ai verified pool and are marked used/bad afterwards. The reserved exit is a temporary hidden route — it never appears in Routing and is removed when the job ends.
2. **Draw a browser identity.** Each launch gets its own coherent fingerprint, ported from the Z.ai generator (`resources/generator/fingerprint.py` → `backend/browser-identity.ts`): a recent Chrome major UA, plausible viewport/cores/memory, locale and timezone matched to the exit IP's country and zone, and per-identity canvas/WebGL/audio noise seeds. The noise is deterministic per identity: hashes differ between accounts but stay stable within one session, because instability itself is a detection signal. The anti-detection script hides `navigator.webdriver`, restores `window.chrome`, plugins, vendor/platform/languages, and the launch uses the same hardened Chromium flags as the Z.ai generator.
3. **Open the sign-in page in a disposable profile.** The window shows the normal QwenWork sign-in/sign-up page through the reserved exit. You complete the registration form and any captcha yourself. An optional email/password is only prefilled into the form; the password is never persisted, logged or sent to the dashboard.
4. **Verify the email automatically (optional).** With an email on one of your Z.ai mail domains, PolyGate polls the shared inbox worker and enters the 6-digit verification code (single field or one-box-per-digit) or opens the verification link. This needs the updated mail worker: redeploy once from **Z.ai → Email setup**. The change is additive — Z.ai link verification is unchanged.
5. **Capture the account through the normal PKCE login.** The window completes the same device flow as **Add account**, and PolyGate polls `deviceToken/poll` through the reserved exit. The account lands in the vault like any manual login, with a refresh token, quota refresh and scheduling. Nothing is imported from cookies or desktop credentials.

One signup runs at a time. **Cancel signup** stops the browser, removes the temporary route and deletes the disposable profile. A timeout (1–30 minutes, default 15) does the same. Closing PolyGate stops a running signup cleanly.

## Limits

- The captcha click stays manual. There is no solver for QwenWork's captcha; this is assisted generation, not unattended batch creation.
- Fingerprint parity reduces account clustering; it does not guarantee that the site's WAF accepts every exit or every signup.
- The proxy pool is verified against chat.z.ai by the Z.ai scanner; the signup job additionally verifies the chosen exit against qwenwork.ai before use.
- A generated account is a normal QwenWork account: quota, plan limits and renewal behave exactly like an account added by hand.

## Files

- `backend/browser-identity.ts` — identity draw, geo matching, noise/anti-detection scripts (unit-tested in `tests/browser-identity.test.ts`).
- `backend/browser.ts` — shared Chromium discovery and the no-Python installer (`/admin/browser`, `/admin/browser/install`).
- `backend/qwenwork-generator.ts` — the supervised signup job (`/admin/qwenwork/signup`).
- `src/qwenwork-signup.tsx` — the Generate account panel in the QwenWork workspace.
- `resources/mail-worker/src/index.js` — verification code extraction alongside links.
