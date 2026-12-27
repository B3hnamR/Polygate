"""Windows-only launcher integration check. Run with python tests/portable-launcher.py."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time


def check():
    repo = Path(__file__).resolve().parents[1]
    with tempfile.TemporaryDirectory(prefix='polygate launcher ') as directory:
        root = Path(directory)
        scripts = root / 'scripts'
        scripts.mkdir()
        (root / 'assets').mkdir()
        shutil.copy(repo / 'assets/icon.ico', root / 'assets')
        shutil.copy(repo / 'tests/fixtures/beta3/scripts/portable.py', scripts)
        # Keep the mock payload and log away from any installed application.
        src = (repo / 'tests/fixtures/beta3/scripts/Portable.cs').read_text(encoding='utf-8')
        location = 'Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData)'
        assert src.count(location) == 1
        (scripts / 'Portable.cs').write_text(src.replace(location, 'Application.StartupPath'), encoding='utf-8')
        sample = root / 'sample'
        sample.mkdir()
        mock = root / 'mock.cs'
        mock.write_text('class Mock {static void Main(string[] args){System.IO.File.AppendAllText('
                        'System.Environment.GetEnvironmentVariable("PG_RESULT"),args.Length == 0 ? "ok" : args[0]);'
                        'System.Threading.Thread.Sleep(900);}}', encoding='ascii')
        compiler = Path(os.environ['WINDIR']) / 'Microsoft.NET/Framework64/v4.0.30319/csc.exe'
        subprocess.run([compiler, '/nologo', '/target:winexe', f'/out:{sample / "Polygate.exe"}', mock], check=True)
        (sample / 'resources').mkdir()
        payload = sample / 'resources/fixture.bin'
        payload.write_bytes(os.urandom(550000))
        launcher = root / 'fixture.exe'
        subprocess.run([sys.executable, scripts / 'portable.py', sample, launcher, '0.0.1'], check=True)
        result = root / 'result'
        env = dict(os.environ, PG_RESULT=str(result))
        def launch(*args):
            return subprocess.Popen([launcher, *args], env=env, cwd=root)
        def wait(child):
            try:
                assert child.wait(timeout=15) == 0
            finally:
                if child.poll() is None:
                    child.kill()
                    child.wait()
        pair = [launch(), launch()]
        for child in pair:
            wait(child)
        assert result.read_text() == 'ok'
        cache = next((root / 'Polygate/portable').glob('0.0.1-*'))
        target = cache / 'resources/fixture.bin'
        assert target.read_bytes() == payload.read_bytes()
        first = target.stat().st_mtime_ns
        wait(launch())
        assert target.stat().st_mtime_ns == first
        target.write_bytes(b'x' * target.stat().st_size)
        wait(launch())
        assert target.read_bytes() == payload.read_bytes()
        repaired = target.stat().st_mtime_ns
        wait(launch('--repair'))
        assert target.stat().st_mtime_ns != repaired
        assert result.read_text() == 'ok' * 4
        wait(launch('--login-minimized'))
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline and result.read_text() == 'ok' * 4:
            time.sleep(0.1)
        assert result.read_text() == 'ok' * 4 + '--login-minimized'
        # Tray launches detach. Let the mock release its executable before cleanup.
        time.sleep(1.1)
        print('Passed first launch, duplicate launch, cache reuse, checksum repair, forced repair and tray startup.')


if __name__ == '__main__':
    check()
