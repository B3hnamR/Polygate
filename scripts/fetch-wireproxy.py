"""Provision public wireproxy artifacts, never execute them. Python standard library only.

Usage: python scripts/fetch-wireproxy.py [all|windows-amd64|linux-amd64|linux-arm64|darwin-amd64|darwin-arm64] [--offline]
Verified archives are cached in build/wireproxy/1.1.3 for offline builds.
"""
import argparse
import gzip
import hashlib
import io
import os
from pathlib import Path
import re
import stat
import sys
import tarfile
import tempfile
import urllib.request

VERSION = '1.1.3'
BASE_URL = 'https://github.com/windtf/wireproxy/releases/download/v1.1.3/'
# Recorded from official release 354845302 asset digests and checksums.txt.
# Historical pufferffish/whyvl repository URLs redirect to windtf/wireproxy.
# https://api.github.com/repos/windtf/wireproxy/releases/tags/v1.1.3
# Do not replace these pins with checksums fetched at build time.
ARCHIVES = {
    'windows-amd64': ('wireproxy_windows_amd64.tar.gz', 'bce041ea9fe0f8a3351301dcbe29cdf6a523bb25cf9c62f17ebb5699a8051d0f'),
    'linux-amd64': ('wireproxy_linux_amd64.tar.gz', 'e88c1d090740373fc606c1bafd81d9a5eadc642cce5667616e20e9d7a444f51c'),
    'linux-arm64': ('wireproxy_linux_arm64.tar.gz', '370e00bd2167960d1ecd1c3c1439715bbaa94a0a110a2040468670c9af6021b6'),
    'darwin-amd64': ('wireproxy_darwin_amd64.tar.gz', '5d89742a0f381d9508d3ad828a0d300dceee24fa49015427eaff42a23f7a50bd'),
    'darwin-arm64': ('wireproxy_darwin_arm64.tar.gz', '28d34342c48c309b628d9c06ab4efc05b82fba49821f360605c02139c02547a5'),
}
BINARY_HASHES = {
    'wireproxy-windows-amd64.exe': 'b176b561fd8bf15d828fcab484cfd5b4fb941cb9f61807901ca64b955af27e1f',
    'wireproxy-linux-amd64': '70ae5e52223dac7974af8d98a321f14a0e1689d2b14655ebc8dadfa1ec69466d',
    'wireproxy-linux-arm64': '5852e32671afb8918c39c59330b85f833c187ed41b6b1f683c90b6bfd320f3fa',
    'wireproxy-darwin-amd64': '1e76b051e47fa34d40904712484ae94b82d9a9ee01afe0a5ceb8f7eac555c7b4',
    'wireproxy-darwin-arm64': '37889c2f0ea4a9f2f59fc1bfefc372b24ffc4e56e2e34a0188aabe3a4e8c1ec3',
    'LICENSE': '12e05cf70e2876d0cfd1c649e1c0032f82a370b365dcccd7d5a03feee17f2625',
}
MAX_ARCHIVE = 8 * 1024 * 1024
MAX_TAR = 32 * 1024 * 1024
MAX_BINARY = 24 * 1024 * 1024


def bounded_read(stream, limit):
    data = stream.read(limit + 1)
    if len(data) > limit:
        raise ValueError('Size limit exceeded')
    return data


def local_bytes(path, limit):
    if not stat.S_ISREG(path.lstat().st_mode):
        raise ValueError(f'Refusing nonregular file: {path}')
    with path.open('rb') as stream:
        return bounded_read(stream, limit)


def verify(data, expected, label):
    if hashlib.sha256(data).hexdigest() != expected:
        raise ValueError(f'SHA256 mismatch: {label}; remove the incorrect file explicitly before retrying')
    return data


def manifest_hashes(directory):
    hashes = {}
    for line in local_bytes(directory / 'sha256.txt', 4096).decode('ascii').splitlines():
        match = re.fullmatch(r'([a-f0-9]{64})  ?\*?([A-Za-z0-9.-]+)', line)
        if not match or match[2] in hashes:
            raise ValueError('Invalid or duplicate wireproxy manifest entry')
        hashes[match[2]] = match[1]
    if hashes != BINARY_HASHES:
        raise ValueError('Wireproxy manifest does not match the pinned release')
    verify(local_bytes(directory / 'LICENSE', 4096), hashes['LICENSE'], 'ISC LICENSE')
    return hashes


def binary_from_archive(data, expected_archive, member_name, expected_binary):
    verify(data, expected_archive, 'release archive')
    if len(data) > MAX_ARCHIVE:
        raise ValueError('Archive size limit exceeded')
    # Bound gzip expansion before tarfile can consume extended headers or padding.
    with gzip.GzipFile(fileobj=io.BytesIO(data)) as compressed:
        raw = bounded_read(compressed, MAX_TAR)
    result = None
    with tarfile.open(fileobj=io.BytesIO(raw), mode='r|') as archive:
        for member in archive:
            if (result is not None or member.name != member_name
                    or member.type not in (tarfile.REGTYPE, tarfile.AREGTYPE)
                    or member.linkname or member.pax_headers or member.issparse()
                    or not 0 < member.size <= MAX_BINARY):
                raise ValueError('Expected exactly one plain wireproxy member; links and paths are forbidden')
            # No extract/extractall: never use archive-controlled paths on disk.
            with archive.extractfile(member) as stream:
                result = bounded_read(stream, MAX_BINARY)
            if len(result) != member.size:
                raise ValueError('Truncated wireproxy member')
    if result is None:
        raise ValueError('Missing wireproxy member')
    return verify(result, expected_binary, member_name)


def atomic_write(path, data, executable=False):
    # Temporary files stay beside their destination; failed writes leave no partial binary.
    fd, temporary = tempfile.mkstemp(prefix='.wireproxy-', dir=path.parent)
    try:
        with os.fdopen(fd, 'wb') as stream:
            stream.write(data)
        if executable:
            os.chmod(temporary, 0o755)
        os.replace(temporary, path)
    finally:
        if os.path.exists(temporary):
            os.unlink(temporary)


def provision(root, target, offline=False):
    directory = root / 'resources' / 'surfshark'
    hashes = manifest_hashes(directory)
    name = 'wireproxy-' + target + ('.exe' if target.startswith('windows-') else '')
    output = directory / name
    if output.exists() or output.is_symlink():
        verify(local_bytes(output, MAX_BINARY), hashes[name], name)
        if not target.startswith('windows-'):
            output.chmod(0o755)
        return output
    asset, expected = ARCHIVES[target]
    cache = root / 'build' / 'wireproxy' / VERSION
    cache.mkdir(parents=True, exist_ok=True)
    archive_path = cache / asset
    if archive_path.exists() or archive_path.is_symlink():
        data = local_bytes(archive_path, MAX_ARCHIVE)
    elif offline:
        raise ValueError(f'Offline cache miss: {asset}')
    else:
        request = urllib.request.Request(BASE_URL + asset, headers={'User-Agent': 'Polygate-build-wireproxy'})
        with urllib.request.urlopen(request, timeout=60) as response:
            if not response.geturl().startswith('https://'):
                raise ValueError('Refusing non-HTTPS release response')
            data = bounded_read(response, MAX_ARCHIVE)
    member = 'wireproxy.exe' if target.startswith('windows-') else 'wireproxy'
    binary = binary_from_archive(data, expected, member, hashes[name])
    # Cache only after both immutable archive and extracted binary checks pass.
    if not archive_path.exists():
        atomic_write(archive_path, data)
    atomic_write(output, binary, executable=not target.startswith('windows-'))
    return output


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('target', nargs='?', default='all', choices=['all', *ARCHIVES])
    parser.add_argument('--offline', action='store_true', help='Use only verified existing files or cached archives')
    args = parser.parse_args()
    root = Path(__file__).resolve().parent.parent
    for target in ARCHIVES if args.target == 'all' else [args.target]:
        print(provision(root, target, args.offline))


if __name__ == '__main__':
    try:
        main()
    except (OSError, ValueError, tarfile.TarError, EOFError) as error:
        sys.exit(f'wireproxy provisioning failed: {error}')
