"""Shared publisher for build.ps1 and package_ui_update.py. Requires Python 3.10+."""

import argparse
from contextlib import ExitStack, contextmanager
from datetime import datetime
import json
from pathlib import Path
import re
import shutil
import sys
from uuid import uuid4
import zipfile

from release_retention import FLAG, MANIFEST, MEMBERS, SUMS, Release, checked, retain, sha, verify

ROOT = Path(__file__).resolve().parents[1]
VERSION = json.loads((ROOT / 'src-tauri/tauri.conf.json').read_text(encoding='utf-8-sig'))['version']
if not re.fullmatch(r'[0-9]+\.[0-9]+\.[0-9]+', VERSION):
    raise ValueError('Unsupported Tauri release version')


def inputs(root):
    sources = {name: root / 'runtime' / name for name in MEMBERS - {'portable.flag'}}
    sources.update({
        'VvU3.exe': root / 'target/release/vvu3.exe',
        'vvu3-ai-engine.exe': root / 'target/release/vvu3-ai-engine.exe',
        'README.md': root / 'README.md',
        'THIRD_PARTY_NOTICES.md': root / 'THIRD_PARTY_NOTICES.md',
        'licenses/libmpv-build.json': root / 'runtime/dependency.json',
    })
    installer = root / f'target/release/bundle/nsis/VvU3_{VERSION}_x64-setup.exe'
    for path in [installer, *sources.values()]:
        if not checked(root, path).is_file() or not path.stat().st_size:
            raise ValueError(f'Missing or empty release input: {path}')
    # A --no-bundle build updates the EXE but leaves the previous NSIS installer.
    # Do not publish this pair or rotate a usable release out of the history.
    if installer.stat().st_mtime + 2 < max(sources[name].stat().st_mtime
                                           for name in ('VvU3.exe', 'vvu3-ai-engine.exe')):
        raise ValueError('Stale NSIS installer: run scripts/build.ps1 before publishing')
    return installer, sources


@contextmanager
def incoming(root, ui):
    # One exclusive mkdir (no retry loop on Windows permission errors). Only
    # remove our own named outputs; never recursively delete a directory.
    folder = checked(root, root / 'dist' / f'.incoming-{uuid4().hex}')
    folder.mkdir()
    stem = f'VvU3-V{VERSION}' + ('-UI' if ui else '')
    build = Release(folder, datetime.now().astimezone(), stem, {})
    try:
        yield build
    finally:
        paths = build.files + [folder / '更新说明.txt'] + [build.portable / name for name in MEMBERS]
        for path in paths:
            checked(root, path).unlink(missing_ok=True)
        for path in (build.portable / 'licenses', build.portable / 'whisper', build.portable / 'sherpa', build.portable, folder):
            if checked(root, path).is_dir():
                path.rmdir()


def stage(root, build, skip_tests):
    installer, sources = inputs(root)
    setup, archive, sums, manifest = build.files
    shutil.copyfile(installer, setup)
    for name, source in sources.items():
        target = build.portable / name
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, target)
    (build.portable / 'portable.flag').write_text(FLAG + '\n', encoding='ascii')
    with zipfile.ZipFile(archive, 'x', zipfile.ZIP_DEFLATED, compresslevel=6) as z:
        for name in sorted(MEMBERS):
            z.write(build.portable / name, name)
    items = [{'file': p.name, 'bytes': p.stat().st_size, 'sha256': sha(p)} for p in (setup, archive)]
    metadata = dict(version=VERSION, stage='development-preview', architecture='windows-x86_64',
                    built_at=datetime.now().astimezone().isoformat(), artifacts=items, signed=False,
                    clean_machine_acceptance='not-tested', tests_skipped=skip_tests, portable_verified=True)
    sums.write_text(''.join(f"{i['sha256']}  {i['file']}\n" for i in items), encoding='ascii')
    manifest.write_text(json.dumps(metadata, indent=2), encoding='utf-8')
    verified = verify(root, build.folder)
    if items[0]['sha256'] != sha(installer) or set(verified.members) != MEMBERS:
        raise ValueError('Installer or portable contents differ from release inputs')
    for name, source in sources.items():
        if verified.members[name] != sha(source):
            raise ValueError(f'Stale portable file: {name}')
    return verified


def install(root, staged, target, note=None):
    """Swap known files only. Undo each move on failure, including final verification."""
    previous = verify(root, target) if checked(root, target / MANIFEST).exists() else None
    incoming_files = staged.files + [staged.portable / name for name in staged.members]
    if note and not checked(root, target / '更新说明.txt').exists():
        text = staged.folder / '更新说明.txt'
        text.write_text(note, encoding='utf-8-sig')
        incoming_files.append(text)

    def move(source, destination):
        # Do not overwrite an untracked file, including a modified portable member.
        if checked(root, destination).exists():
            raise FileExistsError(f'Unmanaged file at release destination: {destination}')
        destination.parent.mkdir(exist_ok=True, parents=True)
        checked(root, source).rename(destination)

    with ExitStack() as rollback:
        if previous:
            stamp = previous.built_at.strftime('%Y%m%dT%H%M%S')
            backup = root / 'dist/history' / f'{stamp}-{uuid4().hex}'
            checked(root, backup).mkdir(parents=True)
            for source in previous.owned_files(root):
                destination = backup / source.relative_to(target)
                move(source, destination)
                rollback.callback(move, destination, source)
        for source in incoming_files:
            destination = target / source.relative_to(staged.folder)
            move(source, destination)
            rollback.callback(move, destination, source)
        result = verify(root, target)
        if (result.members != staged.members or result.built_at != staged.built_at
                or any(sha(checked(root, result.portable / name)) != expected
                       for name, expected in result.members.items())):
            raise ValueError('Final release verification failed')
        rollback.pop_all()
    return result


def publish(root=ROOT, *, ui=False, skip_tests=False, note=None):
    dist = checked(root, root / 'dist')
    dist.mkdir(exist_ok=True)
    lock = checked(root, dist / '.publish.lock')
    with lock.open('xb'):
        pass
    try:
        # A private, empty stage, never a live portable directory or a prior build.
        with incoming(root, ui) as temporary:
            staged = stage(root, temporary, skip_tests)
            target = dist / staged.built_at.strftime('UI-%Y%m%d') if ui else dist
            published = install(root, staged, target, note)
        print(f'Verified: {published.folder}')
        try:
            retain(root, published)
        except (OSError, ValueError) as exc:
            print(f'Cleanup incomplete; verified release retained: {exc}', file=sys.stderr)
        return published
    finally:
        checked(root, lock).unlink()


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    actions = parser.add_mutually_exclusive_group(required=True)
    actions.add_argument('--preview', action='store_true', help='Only inspect existing builds, without writing')
    actions.add_argument('--publish', action='store_true', help='Publish the current release inputs')
    parser.add_argument('--skip-tests', action='store_true')
    args = parser.parse_args()
    if args.preview:
        retain(ROOT)
    else:
        publish(skip_tests=args.skip_tests)
