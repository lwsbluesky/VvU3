"""Recognise VvU3 releases and plan narrowly scoped post-publish cleanup."""

from dataclasses import dataclass
from datetime import datetime
import hashlib
import json
from pathlib import Path
import re
import stat
import sys
import zipfile


MANIFEST = 'release-manifest.json'
SUMS = 'SHA256SUMS.txt'
FLAG = 'VvU3 V2 portable mode; DPAPI uses the current Windows user.'
SENTINEL = 'Synthetic user file: retain across reinstall/uninstall.'
REQUIRED = {'VvU3.exe', 'vvu3-ai-engine.exe', 'libmpv-2.dll', 'portable.flag'}
# Relative paths, never inferred from a user's extracted portable directory.
MEMBERS = REQUIRED | {
    'test-greeting.wav', 'README.md', 'THIRD_PARTY_NOTICES.md',
    'licenses/libmpv-build.json', 'licenses/mpv-LICENSE.GPL',
    'licenses/onnxruntime-LICENSE', 'licenses/onnxruntime-ThirdPartyNotices.txt',
    'licenses/sherpa-onnx-LICENSE', 'sherpa/onnxruntime.dll', 'sherpa/sherpa-onnx-c-api.dll',
    'whisper/LICENSE', 'whisper/dependency.json', 'whisper/whisper-cli.exe',
    'whisper/whisper.dll', 'whisper/ggml.dll', 'whisper/ggml-base.dll',
} | {f'whisper/ggml-cpu-{cpu}.dll' for cpu in (
    'alderlake', 'cannonlake', 'cascadelake', 'haswell', 'icelake',
    'sandybridge', 'skylakex', 'sse42', 'x64')}


def checked(root, path):
    """Reject links (including Windows junctions) in *any* path component."""
    parts = path.relative_to(root).parts
    if not root.is_absolute() or '..' in parts:
        raise ValueError(f'Unsafe path: {path}')
    current = root
    for part in parts:
        current /= part
        try:
            info = current.lstat()
        except FileNotFoundError:
            break
        if stat.S_ISLNK(info.st_mode) or (
                getattr(info, 'st_file_attributes', 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT):
            raise OSError(f'Link or reparse point: {current}')
    return path


def digest(stream):
    h = hashlib.sha256()
    for block in iter(lambda: stream.read(1024 * 1024), b''):
        h.update(block)
    return h.hexdigest()


def sha(path):
    with path.open('rb') as stream:
        return digest(stream)


@dataclass
class Release:
    folder: Path
    built_at: datetime
    stem: str
    members: dict[str, str]

    @property
    def portable(self):
        return self.folder / ('VvU3-Portable' if self.stem.endswith('-UI') else self.stem + '-Portable')

    @property
    def files(self):
        return [self.folder / name for name in (
            self.stem + '-Setup.exe', self.stem + '-Portable.zip', SUMS, MANIFEST)]

    def owned_files(self, root):
        # Even a known name in a live portable tree may have been customised.
        for name, expected in self.members.items():
            path = checked(root, self.portable / name)
            if path.is_file() and sha(path) == expected:
                yield path
        # Side-by-side test EXEs share this portable runtime, not its ZIP.
        # Rotate them with it only when their content still matches the name.
        if checked(root, self.portable).is_dir():
            for path in self.portable.iterdir():
                marker = re.fullmatch(r'VvU3-Preview-([0-9a-f]{16})\.exe', path.name)
                if marker and checked(root, path).is_file() and sha(path).startswith(marker[1]):
                    yield path
        yield from self.files


def verify(root, folder):
    """Read both historical formats. The manifest never supplies arbitrary paths."""
    meta = json.loads(checked(root, folder / MANIFEST).read_text(encoding='utf-8-sig'))
    # PowerShell's 'o' format has seven fractional digits; Python 3.10 accepts six.
    timestamp = re.sub(r'(\.\d{6})\d+', r'\1', meta['built_at']).replace('Z', '+00:00')
    when = datetime.fromisoformat(timestamp)
    setup, archive = meta['artifacts']
    match = re.fullmatch(r'(VvU3-V\d+\.\d+\.\d+(?:-UI)?)-Setup\.exe', setup['file'], re.ASCII)
    if not match or when.tzinfo is None:
        raise ValueError('Invalid build timestamp or installer name')
    release = Release(folder, when, match[1], {})
    installer, portable_zip, sums, _ = release.files
    expected = []
    for path, item in ((installer, setup), (portable_zip, archive)):
        checked(root, path)
        if (item['file'] != path.name or not path.is_file() or not path.stat().st_size
                or path.stat().st_size != item['bytes'] or sha(path) != item['sha256']):
            raise ValueError(f'Invalid artifact: {path}')
        expected.append(f"{item['sha256']}  {path.name}")
    if checked(root, sums).read_text(encoding='utf-8-sig').splitlines() != expected:
        raise ValueError('Invalid SHA256SUMS')
    with installer.open('rb') as stream:
        if stream.read(2) != b'MZ':
            raise ValueError('Invalid Windows installer')
    with zipfile.ZipFile(portable_zip) as z:
        for entry in z.infolist():
            name = entry.filename
            if name in ('licenses/', 'whisper/', 'sherpa/'):
                continue
            if name not in MEMBERS or name in release.members:
                raise ValueError(f'Unexpected portable member: {name}')
            with z.open(entry) as stream:  # Read through EOF for CRC verification.
                release.members[name] = digest(stream)
        if not REQUIRED <= release.members.keys() or z.read('portable.flag').strip() != FLAG.encode():
            raise ValueError('Incomplete portable ZIP')
    return release


def releases(root):
    dist = checked(root, root / 'dist')
    candidates = [dist]
    for base, pattern in ((dist, r'UI-[0-9]{8}'),
                          (dist / 'history', r'[0-9]{8}T[0-9]{6}-[0-9a-f]{32}')):
        if checked(root, base).is_dir():
            candidates.extend(p for p in base.iterdir() if re.fullmatch(pattern, p.name))
    valid = []
    for folder in candidates:
        try:
            if checked(root, folder / MANIFEST).is_file():
                valid.append(verify(root, folder))
        except (OSError, ValueError, KeyError, TypeError, RuntimeError, zipfile.BadZipFile) as exc:
            print(f'Skipping unverified release {folder}: {exc}', file=sys.stderr)
    return sorted(valid, key=lambda r: r.built_at, reverse=True)


def staging_files(root):
    tools = checked(root, root / '.tools')
    if not tools.is_dir():
        return
    for folder in tools.iterdir():
        if re.fullmatch(r'package-[0-9a-f]{32}', folder.name):
            flag = checked(root, folder / 'portable.flag')
            if flag.is_file() and flag.read_bytes().strip() == FLAG.encode():
                for name in sorted(MEMBERS - {'portable.flag'}):
                    path = checked(root, folder / name)
                    if path.is_file():
                        yield path
                yield flag
        elif re.fullmatch(r'安装测试 [0-9a-f]{32}', folder.name):
            sentinel = checked(root, folder / 'user-test-sentinel.txt')
            # Only the exact residue of smoke-installer.ps1 after uninstall.
            if (sentinel.is_file() and list(folder.iterdir()) == [sentinel]
                    and sentinel.read_text(encoding='utf-8-sig').rstrip('\r\n') == SENTINEL):
                yield sentinel


CRATE = r'(?:vvu3(?:_ai_engine|_core)?|playback_smoke)'
DEBUG_FILE = re.compile(rf'{CRATE}(?:-[0-9a-f]{{16}})?\.(?:exe|pdb|d)'
                        rf'|lib{CRATE}-[0-9a-f]{{16}}\.(?:rlib|rmeta)|libvvu3_core\.(?:d|rlib)'
                        r'|(?:vvu3-ai-engine|playback-smoke)\.(?:exe|d)')


def debug_files(root, cutoff):
    # These are test app copies from the V2 smoke runs, not the media fixtures
    # or user data next to them. A newer EXE makes the entire copy ineligible.
    for name in ('feature-ui-app', 'studio-ui-app', 'final-release-ui', '便携测试 空格'):
        folder = root / 'reports/fixtures' / name
        marker = checked(root, folder / 'portable.flag')
        expected = 'Local synthetic fixture only.' if name.endswith('-ui-app') else FLAG
        if not marker.is_file() or marker.read_bytes().strip() != expected.encode():
            continue
        exe = checked(root, folder / 'VvU3.exe')
        if not exe.is_file() or max(exe.stat().st_mtime, marker.stat().st_mtime) >= cutoff:
            continue
        for member in MEMBERS:
            if not member.endswith(('.dll', '.exe')):
                continue
            file = checked(root, folder / member)
            if file.is_file() and file.stat().st_mtime < cutoff:
                yield file
    for folder in (root / 'target/release', root / 'target/release/examples'):
        if checked(root, folder).is_dir():
            for path in folder.iterdir():
                if (re.fullmatch(r'playback[-_]smoke\.(?:d|exe|pdb)', path.name)
                        and checked(root, path).is_file() and path.stat().st_mtime < cutoff):
                    yield path
    debug = root / 'target/debug'
    for folder in (debug, debug / 'deps', debug / 'examples'):
        if checked(root, folder).is_dir():
            for file in folder.iterdir():
                if DEBUG_FILE.fullmatch(file.name) and checked(root, file).is_file():
                    if file.stat().st_mtime < cutoff:
                        yield file
    incremental = checked(root, debug / 'incremental')
    if not incremental.is_dir():
        return
    for crate in incremental.iterdir():
        if not re.fullmatch(rf'{CRATE}-[0-9a-z]{{13}}', crate.name) or not checked(root, crate).is_dir():
            continue
        for session in crate.iterdir():
            if not re.fullmatch(r's-[0-9a-z]{10}-[0-9a-z]{7}-[0-9a-z]{25}', session.name):
                continue
            if not checked(root, session).is_dir() or session.stat().st_mtime >= cutoff:
                continue
            for file in session.iterdir():
                if re.fullmatch(r'[0-9a-z]{25}\.o|(?:dep-graph|query-cache|work-products)\.bin', file.name):
                    if checked(root, file).is_file() and file.stat().st_mtime < cutoff:
                        yield file


def retain(root, published=None):
    """No published release means read-only preview. Never recursively remove a tree."""
    builds = releases(root)
    if published is not None:
        # A clock adjustment must not cause the just-published build to expire.
        if published not in builds:
            raise ValueError('Published release not verified; refusing to clean')
        builds.remove(published)
        builds.insert(0, published)
    for build in builds[:2]:
        print(f'Keep {build.built_at.isoformat()} {build.folder.relative_to(root)}')
    if not builds:
        return
    files = [path for build in builds[2:] for path in build.owned_files(root)]
    files.extend(staging_files(root))
    if len(builds) >= 3:
        # Debug binaries are normally compiled *before* their package. Keep
        # everything since the last expired build, not just since the previous one.
        cutoff = min(b.built_at.timestamp() for b in builds[:3])
        files.extend(debug_files(root, cutoff))
    size = sum(checked(root, p).stat().st_size for p in files)
    print(f'{"Preview" if published is None else "Cleanup"}: {len(files)} files, {size} bytes')
    if published is None:
        return
    parents = set()
    for file in files:
        checked(root, file).unlink()
        parents.add(file.parent)
    # Only try empty generated directories, never data or shared Cargo parents.
    for folder in sorted(parents, key=lambda p: -len(p.parts)):
        if folder not in (root / 'dist', root / 'target/debug', root / 'target/debug/deps',
                          root / 'target/debug/examples', root / 'target/release', root / 'target/release/examples'):
            try:
                checked(root, folder).rmdir()
            except OSError:
                pass  # Extra files or data stay in place.
