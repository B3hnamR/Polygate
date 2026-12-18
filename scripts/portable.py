"""Wrap verified electron-builder --dir output in a Windows launcher with a seekable ZIP overlay."""
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import zipfile


def digest(path):
    with path.open('rb') as stream:
        sha = hashlib.sha256()
        for block in iter(lambda: stream.read(1024 * 1024), b''):
            sha.update(block)
        return sha.hexdigest()


def package(source, output, version):
    root = Path(__file__).resolve().parents[1]
    files = sorted(p for p in source.rglob('*') if p.is_file())
    if not (source / 'Polygate.exe').is_file() or output.exists():
        raise ValueError('Expected unpacked Polygate and a new destination')
    with tempfile.TemporaryDirectory(dir=output.parent) as temp:
        manifest = Path(temp) / 'files'
        manifest.write_text(version + '\n' + ''.join(
            f'{digest(p)}\t{p.stat().st_size}\t{p.relative_to(source).as_posix()}\n'
            for p in files), encoding='utf-8')
        exe = Path(temp) / 'launcher.exe'
        compiler = Path(os.environ['WINDIR']) / 'Microsoft.NET/Framework64/v4.0.30319/csc.exe'
        subprocess.run([compiler, '/nologo', '/target:winexe', '/platform:x64',
                        '/optimize+', '/r:System.IO.Compression.dll',
                        f'/win32icon:{root / "assets/icon.ico"}', f'/out:{exe}',
                        f'/resource:{manifest},files', root / 'scripts/Portable.cs'], check=True)
        with zipfile.ZipFile(exe, 'a', zipfile.ZIP_DEFLATED, compresslevel=6) as archive:
            for path in files:
                archive.write(path, path.relative_to(source).as_posix())
        if exe.stat().st_size > 1536 * 1024**2:
            raise ValueError('Portable exceeds the update download limit')
        with zipfile.ZipFile(exe) as archive:
            if archive.testzip() is not None:
                raise ValueError('Portable archive verification failed')
        exe.rename(output)


if __name__ == '__main__':
    package(Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3])
