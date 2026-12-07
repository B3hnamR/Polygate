import { expect, test } from 'bun:test';
import { existsSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { spawnSync } from 'node:child_process';

// Source contracts only: do not invoke builds, installers, services or downloaded runtimes.
const root = path.resolve(import.meta.dir, '..');
const read = (file: string) => readFileSync(path.join(root, file), 'utf8').replace(/\r\n/g, '\n');
const workflow = read('.github/workflows/release.yml');
const builder = read('scripts/build-desktop.ts');
const installer = read('install.sh');
const cli = read('install/polygate');
const bash = process.platform === 'win32' ? 'C:\\Program Files\\Git\\bin\\bash.exe' : '/bin/bash';
const shellTest = test.skipIf(!existsSync(bash));
const fn = (source: string, name: string) => source.match(new RegExp(`^${name}\\(\\) \\{[\\s\\S]*?^\\}`, 'm'))![0];
const shell = (code: string) => spawnSync(bash, ['--noprofile', '--norc', '-c', 'set -Eeuo pipefail\n' + code], { encoding: 'utf8', timeout: 10000 });

// macOS BSD readlink lacks GNU -e used by Linux install.sh's opt_ours; Linux and Windows Git Bash provide GNU readlink.
test.skipIf(process.platform === 'darwin' || !existsSync(bash))('ownership checks include double-dot files and reject redirected roots and empty symlink directories', () => {
  const code = fn(installer, 'opt_ours').replaceAll('/opt/polygate', '$fixture');
  const run = shell(`fixture=$(mktemp -d); trap 'rm -rf "$fixture"' EXIT
${code}
mkdir "$fixture/releases"
opt_ours
touch "$fixture/..foreign"
if opt_ours; then exit 21; fi
rm "$fixture/..foreign"
touch "$fixture/releases/..foreign"
if opt_ours; then exit 22; fi
rm "$fixture/releases/..foreign"
mv "$fixture/releases" "$fixture/actual"
ln -s actual "$fixture/releases"
if opt_ours; then exit 23; fi`);
  expect(run.status, run.stderr).toBe(0);
});

shellTest('uninstall refuses transitional or unknown service states and stop errors before deleting anything', () => {
  for (const state of ['active', 'activating', 'deactivating', 'reloading', '', 'query-error', 'stop-error']) {
    const run = shell(`${fn(cli, 'cmd_uninstall')}
systemctl() { if [ "$1" = disable ]; then [ "$STATE" != stop-error ]; elif [ "$STATE" = query-error ]; then return 1; else printf '%s' "$STATE"; fi; }
rm() { echo DELETION; exit 41; }
STATE='${state}'
if cmd_uninstall --yes; then exit 42; fi`);
    expect(run.status, run.stderr).toBe(0);
    expect(run.stdout).not.toContain('DELETION');
  }
});

shellTest('rollback health uses the restored management program without depending on a CLI health command', () => {
  const run = shell(`${fn(installer, 'wait_healthy').replace('. /etc/polygate/polygate.env', ':')}
runuser() { printf '%s\\n' "$*"; }
sleep() { exit 43; }
wait_healthy`);
  expect(run.status, run.stderr).toBe(0);
  expect(installer).toContain('build/manage.js request /healthz </dev/null');
  expect(fn(installer, 'wait_healthy')).not.toContain('"$CLI" health');
});

shellTest('piped installers tolerate an unset BASH_SOURCE and keep update intent on handover', () => {
  const expression = installer.match(/! cmp -s [^;]+/)![0];
  const run = spawnSync(bash, ['--noprofile', '--norc'], { input: `set -u\nwork=/nonexistent\nif ${expression}; then echo handover; fi\n`, encoding: 'utf8' });
  expect(run.status, run.stderr).toBe(0);
  expect(run.stdout).toContain('handover');
  expect(installer).toContain('"${ORIG_ARGS[@]}" --update');
});

shellTest('update state parsing honors shell quoting, export and a missing variable', () => {
  const assignment = installer.match(/^    STATE_SET=.+$/m)![0].trim();
  for (const value of ['', 'export POLYGATE_STATE="/custom data" # comment', 'POLYGATE_STATE="/var/lib/polygate/"']) {
    const run = shell(`fixture=$(mktemp); trap 'rm -f "$fixture"' EXIT
printf '%s\\n' '${value}' >"$fixture"
POLYGATE_STATE=/inherited
${assignment.replace('. /etc/polygate/polygate.env', '. "$fixture"')}
printf '<%s>' "$STATE_SET"`);
    expect(run.status, run.stderr).toBe(0);
    expect(run.stdout).toBe(value === '' ? '<>' : value.includes('custom') ? '</custom data>' : '</var/lib/polygate/>');
  }
  expect(installer).toContain('The installed environment file is missing or redirected');
});

test('Linux installation restores execute permission for every bundled helper family', () => {
  for (const file of ['warp/usque-linux-*', 'psiphon/psiphon-tunnel-core-linux-*', 'surfshark/wireproxy-linux-*']) expect(installer).toContain(file);
});

test('Docker runtime receives only selected Linux helpers and includes Psiphon data', () => {
  const docker = read('Dockerfile');
  const runtime = docker.slice(docker.lastIndexOf('\nFROM oven/bun:'));
  for (const family of ['warp', 'surfshark', 'psiphon']) expect(runtime).toContain(`COPY --from=wireproxy /out/${family} /app/${family}`);
  expect(docker).toContain('usque-linux-${TARGETARCH}');
  expect(docker).toContain('wireproxy-linux-${TARGETARCH}');
  expect(docker).toContain('if [ "$TARGETARCH" = amd64 ]; then cp resources/psiphon/psiphon-tunnel-core-linux-amd64');
  for (const file of ['psiphon.json', 'server-list.dat']) expect(docker).toContain(`resources/psiphon/${file}`);
  expect(runtime).not.toContain('COPY resources/');
});

test('Windows release uploads only the verified invocation, preserving the portable binary name', () => {
  const pkg = JSON.parse(read('package.json'));
  expect(pkg.build.win.artifactName).toBe('Polygate-${version}-Windows-x64.exe');
  expect(builder).toContain("path.join(root, 'release', `Polygate-${version}-${stamp}`)");
  expect(builder).toContain('if (existsSync(output)) throw new Error');
  expect(builder).toContain('`Polygate-${version}-Windows-x64.exe`');
  expect(builder).toContain("writeFileSync(exe + '.sha256'");
  expect(builder).toContain("path.relative(root, exe).split(path.sep).join('/')");
  expect(builder).toContain('appendFileSync(process.env.GITHUB_OUTPUT, `executable=${artifact}\\nchecksum=${artifact}.sha256\\n`)');
  expect(builder.indexOf('appendFileSync(process.env.GITHUB_OUTPUT')).toBeGreaterThan(builder.indexOf("writeFileSync(exe + '.sha256'"));
  const windows = workflow.slice(workflow.indexOf('\n  windows:'), workflow.indexOf('\n  draft-release:'));
  expect(windows).toMatch(/id: desktop\s+run: bun run dist/);
  expect(windows).toContain('${{ steps.desktop.outputs.executable }}');
  expect(windows).toContain('${{ steps.desktop.outputs.checksum }}');
  expect(windows).toContain('if-no-files-found: error');
  expect(windows).not.toMatch(/release\/[^\n]*\*|Get-ChildItem/);
});

test('Docker copies the favicon public directory before building the UI', () => {
  const ui = read('Dockerfile').split('\nFROM oven/bun:')[0];
  expect(read('index.html')).toContain('href="/favicon.svg"');
  expect(existsSync(path.join(root, 'public/favicon.svg'))).toBe(true);
  expect(ui).toContain('COPY public ./public');
  expect(ui.indexOf('COPY public ./public')).toBeLessThan(ui.indexOf('RUN npm run build:ui'));
});

test('fresh non-TLS choices reconcile retained HTTPS before any service startup, never on update', () => {
  const main = installer.slice(installer.indexOf('\nmain() {'));
  expect(main).toContain("grep -Fq 'https-disable-offline'");
  expect(main.indexOf("grep -Fq 'https-disable-offline'")).toBeLessThan(main.indexOf('install_release'));
  expect(main).toContain('if [ "$UPDATE" = 0 ]; then\n    case "$MODE" in local|proxy|http) https_disable ;; esac\n  fi\n  start_service');
  expect(main.indexOf('configure_service')).toBeLessThan(main.indexOf('https_disable'));
  expect(main.indexOf('https_disable')).toBeLessThan(main.indexOf('start_service'));
  const disable = installer.slice(installer.indexOf('\nhttps_disable() {'), installer.indexOf('\nhttps_setup() {'));
  expect(disable).toContain('systemctl daemon-reload && systemctl stop polygate || die');
  expect(disable).toContain('systemctl is-active --quiet polygate');
  expect(disable).toContain('runuser -u polygate --preserve-environment -- "$release/bin/bun" "$release/build/manage.js" https-disable-offline --service-stopped');
  expect(disable.indexOf('systemctl stop polygate')).toBeLessThan(disable.indexOf('https-disable-offline'));
  expect(disable).toContain('|| die');
  expect(disable).not.toMatch(/\brm\b|\bchown\b/);
  // Updates continue to preserve operator-managed host/proxy/cookie/HTTPS settings.
  expect(installer).toContain('if [ "$UPDATE" = 1 ] && [ -f /etc/polygate/polygate.env ]; then src=/etc/polygate/polygate.env; fi');
  expect(installer).toContain('MODE=; FW_PORTS=');
});

test('offline HTTPS reconciliation changes only the HTTPS mode and preserves stored certificates', () => {
  const manager = read('backend/manage.ts');
  const start = manager.indexOf("if(command==='https-disable-offline')");
  expect(start).toBeGreaterThan(0);
  const end = manager.indexOf('\n  if(', start + 1);
  const disable = manager.slice(start, end === -1 ? undefined : end);
  expect(disable).toContain("mode:'off'");
  expect(disable).toContain('persist()');
  expect(disable).toContain('settings.https');
  expect(disable).toContain('--service-stopped');
  expect(disable).not.toMatch(/unlink|rmSync|settings\s*=\s*initialSettings/);
});

// docs/ is kept out of git on purpose (.gitignore): these documents exist only in a developer's checkout, so a clean checkout skips them.
const localDocs = ['docs/LINUX.md', 'docs/BUILD.md', 'docs/VERIFICATION.md', 'docs/README.md'].every(f => existsSync(path.join(root, f)));

test.skipIf(!localDocs)('active packaging docs use current environment, command, service and repository names', () => {
  for (const file of ['docs/LINUX.md', 'docs/BUILD.md', 'docs/VERIFICATION.md', 'docs/README.md']) {
    expect({ file, obsolete: /OCGATE_|\bocgate\b/i.test(read(file)) }).toEqual({ file, obsolete: false });
  }
  const linux = read('docs/LINUX.md');
  expect(linux).toContain('B3hnamR/Polygate');
  expect(linux).toContain('/etc/polygate/polygate.env');
  expect(linux).toContain('sudo polygate https disable');
  expect(linux).toContain('docker compose logs polygate');
});

test.skipIf(!localDocs)('verification distinguishes dated evidence from current instructions and isolates desktop smoke data', () => {
  const verification = read('docs/VERIFICATION.md');
  expect(verification).toContain('2026-10-25');
  expect(verification).toContain('2026-10-26');
  expect(verification).toContain('102 passed, 0 skipped, 0 failed, 715 assertions');
  expect(verification).toContain('source-reviewed only');
  expect(verification).toContain("$env:POLYGATE_DESKTOP_SMOKE = '1'");
  expect(verification).toContain('$env:POLYGATE_USER_DATA = Join-Path');
  expect(verification).toContain('[guid]::NewGuid()');
  expect(verification).toContain('not `POLYGATE_STATE` alone');
  expect(verification).toContain('not a network sandbox');
});
