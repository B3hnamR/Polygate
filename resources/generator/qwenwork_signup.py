#!/usr/bin/env python3
"""QwenWork automated signup runner reusing Z.ai's Python + Playwright Chromium setup.

No separate Chromium install or Node/Bun runtime is needed: this runs inside Z.ai's
existing Playwright environment (`state/zai/genenv` + `state/zai/ms-playwright`) and
reuses `fingerprint.py` from `resources/generator/`.

Emits newline-delimited JSON events to stdout:
  {"event":"log","message":"..."}
  {"event":"state","state":"waiting"|"captcha"}
  {"event":"done"}
  {"event":"error","message":"..."}
"""
import argparse
import json
import os
import re
import shutil
import sys
import time
import urllib.parse
import urllib.request

try:
    from playwright.sync_api import sync_playwright
except Exception as exc:  # pragma: no cover - surfaced clearly to host
    print(json.dumps({"event": "error", "message": f"Playwright not available: {exc}"}), flush=True)
    sys.exit(2)

SCRIPT_DIR = os.path.dirname(os.path.abspath(__file__))
if SCRIPT_DIR not in sys.path:
    sys.path.insert(0, SCRIPT_DIR)

try:
    import fingerprint as fp_mod
except Exception:
    fp_mod = None


def emit(event: str, **kwargs) -> None:
    payload = {"event": event, **kwargs}
    print(json.dumps(payload), flush=True)


def log(msg: str) -> None:
    emit("log", message=msg)


DETECT_CAPTCHA_JS = """() => {
  const visible = (el) => {
    const s = window.getComputedStyle(el);
    if (s.display === 'none' || s.visibility === 'hidden' || s.opacity === '0') return false;
    const rect = el.getBoundingClientRect();
    return rect.width > 40 && rect.height > 40;
  };
  const title = (document.title || '').toLowerCase();
  const bodyText = (document.body?.innerText || '').slice(0, 1200).toLowerCase();
  if (title === 'verification' || /real person|verify you are human|complete the captcha|slide to verify|人机验证/i.test(bodyText)) {
    return { captcha: true };
  }
  const aliyunPopup = [...document.querySelectorAll('#aliyunCaptcha-window-popup, [id*="aliyunCaptcha"], .aliyunCaptcha-window')].some(visible);
  if (aliyunPopup) return { captcha: true };
  const iframes = [...document.querySelectorAll('iframe')];
  const hasChallenge = iframes.some(el => {
    const src = (el.getAttribute('src') || '').toLowerCase();
    return /captcha|turnstile|hcaptcha|recaptcha|aliyun|waf|challenge/.test(src) && visible(el);
  });
  return { captcha: hasChallenge };
}"""

DRIVE_STEP_JS = """(ctx) => {
  const visible = (el) => {
    if (!el) return false;
    const s = window.getComputedStyle(el);
    if (s.display === 'none' || s.visibility === 'hidden' || s.opacity === '0') return false;
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0;
  };
  const labelOf = (el) => ((el.textContent || el.value || el.getAttribute('aria-label') || '') + '').trim();
  const isDisabled = (el) => Boolean(el.disabled) || el.getAttribute('aria-disabled') === 'true';
  const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value')?.set;
  const setVal = (el, val) => {
    if (!val || el.value === val) return false;
    el.focus();
    if (setter) setter.call(el, val); else el.value = val;
    el.dispatchEvent(new Event('input', { bubbles: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
    return true;
  };
  const inputs = [...document.querySelectorAll('input')].filter(visible);
  const buttons = [...document.querySelectorAll('button, [role="button"], a, [role="tab"]')].filter(visible);
  const otpVisible = inputs.some(i =>
    i.getAttribute('maxlength') === '1' || i.getAttribute('maxlength') === '6' ||
    i.matches('input[autocomplete="one-time-code"], input[inputmode="numeric"], input[placeholder*="verification" i], input[placeholder*="code" i], input[name*="code" i]')
  );
  if (location.pathname.includes('selectAccounts') || (!location.pathname.includes('sign') && !location.pathname.includes('register') && !inputs.length && !ctx.clickedConsent)) {
    const authBtn = buttons.find(b => !isDisabled(b) && /^(authorize|allow|confirm|grant|accept|approve|continue|授权|确认|同意)$/i.test(labelOf(b)));
    if (authBtn) { authBtn.click(); return { action: 'consent' }; }
    if (ctx.email) {
      const card = buttons.find(b => !isDisabled(b) && labelOf(b).toLowerCase().includes(ctx.email.toLowerCase()));
      if (card) { card.click(); return { action: 'consent' }; }
    }
  }
  if (otpVisible) return { action: 'await_code' };
  if (!ctx.acceptedTerms) {
    const agree = buttons.find(b => !isDisabled(b) && /^(agree and continue|agree & continue|accept and continue|i agree|同意并继续)$/i.test(labelOf(b)));
    if (agree) { agree.click(); return { action: 'accept_terms' }; }
  }
  const pageText = (document.body?.innerText || '').slice(0, 1500);
  if ((ctx.onboardingSteps || 0) < 5 && (location.search.includes('onboarding') || /how will you use qwenwork|choose how you'd like to get started/i.test(pageText))) {
    const personal = [...document.querySelectorAll('label, [role="radio"], button, div')].find(el => {
      if (!visible(el)) return false;
      const txt = (el.textContent || '').trim();
      return /^for personal use/i.test(txt) && txt.length < 120;
    });
    if (personal) {
      const radio = personal.querySelector('input[type="radio"]');
      if (radio ? !radio.checked : personal.getAttribute('aria-checked') !== 'true') personal.click();
    }
    const nextBtn = buttons.find(b => !isDisabled(b) && (b.matches('button[type="submit"]') || /^(continue|get started|finish|next|done|skip|继续|完成)$/i.test(labelOf(b))));
    if (nextBtn) { nextBtn.click(); return { action: 'onboarding' }; }
  }
  const passwords = inputs.filter(i => i.type === 'password');
  const emailInput = inputs.find(i => i.matches('input[type="email"], input[name*="email" i], input[placeholder*="email" i], input[autocomplete="email"]'));
  const nameInput = inputs.find(i => i !== emailInput && i.type !== 'password' && i.type !== 'checkbox' && /name|nick/i.test(`${i.name} ${i.placeholder} ${i.getAttribute('aria-label') || ''}`));
  if (!inputs.length && !emailInput) {
    const emailBtn = buttons.find(b => !isDisabled(b) && /^(continue with email|sign in with email|sign up with email|use email|email|邮箱登录|邮箱注册)$/i.test(labelOf(b)));
    if (emailBtn) { emailBtn.click(); return { action: 'switch_email' }; }
  }
  if (!ctx.switchedToSignup && passwords.length <= 1 && !nameInput) {
    const sw = buttons.find(b => !isDisabled(b) && /^(sign up|create account|create an account|register|no account.*sign up|注册|立即注册)$/i.test(labelOf(b)));
    if (sw && !sw.matches('button[type="submit"]')) { sw.click(); return { action: 'switch_signup' }; }
  }
  let changed = false;
  if (emailInput && ctx.email && setVal(emailInput, ctx.email)) changed = true;
  if (nameInput && ctx.name && setVal(nameInput, ctx.name)) changed = true;
  if (ctx.password) {
    for (const pw of passwords) { if (setVal(pw, ctx.password)) changed = true; }
  }
  const cbs = inputs.filter(i => i.type === 'checkbox');
  for (const cb of cbs) {
    if (!cb.checked) {
      const txt = (cb.closest('label, form, div')?.textContent || '').toLowerCase();
      if (/agree|terms|privacy|policy|consent|条款|协议/.test(txt) || cbs.length === 1) { cb.click(); changed = true; }
    }
  }
  if (changed) return { action: 'filled' };
  if (!ctx.requestedCode) {
    const codeBtn = buttons.find(b => !isDisabled(b) && /(send code|get code|send verification|verify email|发送验证码|获取验证码)/i.test(labelOf(b)));
    if (codeBtn) { codeBtn.click(); return { action: 'request_code' }; }
  }
  if (!ctx.submittedForm && (!emailInput || Boolean(emailInput.value.trim()))) {
    const sub = buttons.find(b => !isDisabled(b) && (b.matches('button[type="submit"]') || /^(continue with email|sign in with email|sign up with email|sign up|create account|register|continue|next|submit|finish|注册|下一步|继续)$/i.test(labelOf(b))));
    if (sub) { sub.click(); return { action: 'submit_form' }; }
  }
  return { action: 'idle' };
}"""

FILL_CODE_JS = """(code) => {
  const visible = (el) => {
    const s = window.getComputedStyle(el);
    const r = el.getBoundingClientRect();
    return s.display !== 'none' && s.visibility !== 'hidden' && r.width > 0 && r.height > 0;
  };
  const inputs = [...document.querySelectorAll('input')].filter(visible);
  const single = inputs.filter(el => (el.getAttribute('maxlength') || '').trim() === '1');
  const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value')?.set;
  const put = (el, val) => {
    el.focus();
    if (setter) setter.call(el, val); else el.value = val;
    el.dispatchEvent(new Event('input', { bubbles: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
  };
  if (single.length >= code.length) {
    for (let i = 0; i < code.length; i++) put(single[i], code[i]);
    return true;
  }
  const selectors = [
    'input[autocomplete="one-time-code"]', 'input[maxlength="6"]', 'input[inputmode="numeric"]',
    'input[placeholder*="verification" i]', 'input[placeholder*="code" i]', 'input[name*="code" i]',
    'input[type="tel"]', 'input[type="number"]',
  ];
  for (const sel of selectors) {
    const el = inputs.find(input => input.matches(sel));
    if (el) { put(el, code); return true; }
  }
  return false;
}"""

CLICK_VERIFY_SUBMIT_JS = """() => {
  const buttons = [...document.querySelectorAll('button, [role="button"]')].filter(el => {
    const s = window.getComputedStyle(el);
    const r = el.getBoundingClientRect();
    return s.display !== 'none' && s.visibility !== 'hidden' && r.width > 0 && r.height > 0 && !el.disabled;
  });
  const btn = buttons.find(b => b.matches('button[type="submit"]') || /^(verify|confirm|continue|submit|sign in|log in|verify & continue|verify and continue|sign up|create account|next|complete|确认|提交|验证)$/i.test((b.textContent || '').trim()));
  if (btn) { btn.click(); return true; }
  return false;
}"""

CODE_RE = re.compile(r"\b(\d{6})\b")
LINK_RE = re.compile(r"https://[a-z0-9.-]*(?:qwen|qoder|aliyun|alibabacloud|z\.ai)[a-z0-9.-]*/[^\s\"'<>]+", re.I)


def http_get_json(url: str, headers: dict, timeout: int = 8):
    req = urllib.request.Request(url, headers=headers, method="GET")
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return json.loads(resp.read().decode("utf-8", "replace"))


def poll_verification(args, since_ms: int):
    try:
        if args.mail_provider == "cloudflare" and args.inbox_url and args.email:
            sep = "&" if "?" in args.inbox_url else "?"
            url = f"{args.inbox_url}{sep}to={urllib.parse.quote(args.email)}&since={since_ms}"
            hdrs = {"accept": "application/json"}
            if args.inbox_secret:
                hdrs["x-inbox-secret"] = args.inbox_secret
                hdrs["authorization"] = f"Bearer {args.inbox_secret}"
            doc = http_get_json(url, hdrs)
            if isinstance(doc, dict):
                code = str(doc.get("code") or "").strip()
                link = str(doc.get("link") or "").strip()
                if code or link:
                    return (code or None, link or None)
                msgs = doc.get("messages") or doc.get("emails") or []
                for m in msgs:
                    blob = f"{m.get('subject', '')} {m.get('text', '')} {m.get('html', '')}"
                    mc = CODE_RE.search(blob)
                    ml = LINK_RE.search(blob)
                    if mc or ml:
                        return (mc.group(1) if mc else None, ml.group(0) if ml else None)
        elif args.mail_provider == "temptf" and args.email:
            url = f"https://temp.tf/api/check?email={urllib.parse.quote(args.email)}"
            hdrs = {
                "accept": "application/json",
                "origin": "https://temp.tf",
                "referer": "https://temp.tf/",
                "user-agent": "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36",
            }
            doc = http_get_json(url, hdrs)
            msgs = doc.get("emails") or doc.get("messages") or (doc if isinstance(doc, list) else [])
            for m in msgs:
                if not isinstance(m, dict):
                    continue
                blob = f"{m.get('subject', '')} {m.get('body', '')} {m.get('text', '')} {m.get('html', '')}"
                mc = CODE_RE.search(blob)
                ml = LINK_RE.search(blob)
                if mc or ml:
                    return (mc.group(1) if mc else None, ml.group(0) if ml else None)
        elif args.mail_provider == "tempmail_lol" and args.tempmail_token:
            url = f"https://api.tempmail.lol/v3/inboxes/{urllib.parse.quote(args.tempmail_token)}/emails"
            hdrs = {"accept": "application/json"}
            if args.tempmail_key:
                hdrs["authorization"] = f"Bearer {args.tempmail_key}"
            doc = http_get_json(url, hdrs)
            msgs = doc.get("emails") or doc.get("data") or (doc if isinstance(doc, list) else [])
            for m in msgs:
                if not isinstance(m, dict):
                    continue
                blob = f"{m.get('subject', '')} {m.get('body', '')} {m.get('text', '')} {m.get('html', '')}"
                mc = CODE_RE.search(blob)
                ml = LINK_RE.search(blob)
                if mc or ml:
                    return (mc.group(1) if mc else None, ml.group(0) if ml else None)
    except Exception:
        return None
    return None


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--login-url", required=True)
    parser.add_argument("--email", default="")
    parser.add_argument("--name", default="")
    parser.add_argument("--password", default="")
    parser.add_argument("--profile-dir", required=True)
    parser.add_argument("--headless", default="0")
    parser.add_argument("--proxy", default="")
    parser.add_argument("--mail-provider", default="cloudflare")
    parser.add_argument("--inbox-url", default="")
    parser.add_argument("--inbox-secret", default="")
    parser.add_argument("--tempmail-token", default="")
    parser.add_argument("--tempmail-key", default="")
    parser.add_argument("--timeout-sec", type=int, default=180)
    args = parser.parse_args()

    headless = args.headless in ("1", "true", "yes")
    os.makedirs(args.profile_dir, exist_ok=True)
    launch_kwargs = {
        "headless": headless,
        "args": ["--disable-blink-features=AutomationControlled", "--no-default-browser-check"],
    }
    if args.proxy:
        launch_kwargs["proxy"] = {"server": args.proxy}
    if fp_mod is not None and hasattr(fp_mod, "build_identity"):
        try:
            ident = fp_mod.build_identity()
            if ident.get("user_agent"):
                launch_kwargs["user_agent"] = ident["user_agent"]
            if ident.get("viewport"):
                launch_kwargs["viewport"] = ident["viewport"]
        except Exception:
            pass

    context = None
    try:
        with sync_playwright() as p:
            log("Launching shared Z.ai Playwright Chromium…")
            context = p.chromium.launch_persistent_context(args.profile_dir, **launch_kwargs)
            page = context.pages[0] if context.pages else context.new_page()
            log("Opening QwenWork signup page…")
            try:
                page.goto(args.login_url, wait_until="domcontentloaded", timeout=30000)
            except Exception:
                log("Page load issue; continuing.")
            emit("state", state="waiting")

            deadline = time.time() + max(30, args.timeout_sec)
            since_ms = int(time.time() * 1000)
            ctx = {
                "email": args.email,
                "name": args.name,
                "password": args.password,
                "switchedToSignup": False,
                "submittedForm": False,
                "acceptedTerms": False,
                "onboardingSteps": 0,
                "requestedCode": False,
                "clickedConsent": False,
            }
            verification_done = False
            last_mail = 0.0
            in_captcha = False

            while time.time() < deadline:
                try:
                    cap = page.evaluate(DETECT_CAPTCHA_JS)
                    if isinstance(cap, dict) and cap.get("captcha"):
                        if not in_captcha:
                            in_captcha = True
                            emit("state", state="captcha")
                            log("Captcha shown — solve it in the browser window.")
                        time.sleep(1.0)
                        continue
                    if in_captcha:
                        in_captcha = False
                        emit("state", state="waiting")
                        log("Captcha cleared; continuing signup automation.")

                    step = page.evaluate(DRIVE_STEP_JS, ctx)
                    action = step.get("action") if isinstance(step, dict) else "idle"
                    if action == "switch_signup":
                        ctx["switchedToSignup"] = True
                        log("Switched to Sign Up form.")
                    elif action == "accept_terms":
                        ctx["acceptedTerms"] = True
                        log("Accepted Terms of Service.")
                    elif action == "onboarding":
                        ctx["onboardingSteps"] += 1
                        log("Completed onboarding step.")
                    elif action == "request_code":
                        ctx["requestedCode"] = True
                        log("Requested email verification code.")
                    elif action == "submit_form":
                        ctx["submittedForm"] = True
                        log("Submitted signup form.")
                    elif action == "consent":
                        ctx["clickedConsent"] = True
                        log("Approved OAuth authorization.")

                    if args.email and not verification_done and time.time() - last_mail >= 4.0:
                        last_mail = time.time()
                        hit = poll_verification(args, since_ms)
                        if hit:
                            code, link = hit
                            if code and page.evaluate(FILL_CODE_JS, code):
                                log("Verification code entered.")
                                verification_done = True
                                time.sleep(0.4)
                                page.evaluate(CLICK_VERIFY_SUBMIT_JS)
                            elif link:
                                log("Opening verification link.")
                                verification_done = True
                                try:
                                    page.goto(link, wait_until="domcontentloaded", timeout=30000)
                                except Exception:
                                    pass
                except Exception:
                    pass
                time.sleep(1.2)
            emit("done")
            return 0
    except Exception as exc:
        emit("error", message=str(exc)[:300])
        return 1
    finally:
        if context is not None:
            try:
                context.close()
            except Exception:
                pass
        shutil.rmtree(args.profile_dir, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
