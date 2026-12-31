"""Verify deliverable hashes and every portable member against release inputs."""
import hashlib
import json
from pathlib import Path
import zipfile
from release_retention import verify

ROOT = Path(__file__).resolve().parents[1]


def digest(data):
    return hashlib.sha256(data).hexdigest()


def main():
    dist = ROOT / 'dist'
    release = verify(ROOT, dist)
    manifest = json.loads((dist / 'release-manifest.json').read_text(encoding='utf-8-sig'))
    checks = []
    expected_sums = []
    for artifact in manifest['artifacts']:
        path = dist / artifact['file']
        data = path.read_bytes()
        assert len(data) == artifact['bytes'], f'Size mismatch: {path.name}'
        assert digest(data) == artifact['sha256'], f'Hash mismatch: {path.name}'
        expected_sums.append(f"{artifact['sha256']}  {path.name}")
        checks.append({'artifact': path.name, 'bytes': len(data), 'sha256': digest(data)})
    assert (dist / 'SHA256SUMS.txt').read_text().splitlines() == expected_sums
    sources = {
        'VvU3.exe': ROOT / 'target/release/vvu3.exe',
        'vvu3-ai-engine.exe': ROOT / 'target/release/vvu3-ai-engine.exe',
        'libmpv-2.dll': ROOT / 'runtime/libmpv-2.dll',
        'test-greeting.wav': ROOT / 'runtime/test-greeting.wav',
        'README.md': ROOT / 'README.md',
        'THIRD_PARTY_NOTICES.md': ROOT / 'THIRD_PARTY_NOTICES.md',
        'licenses/libmpv-build.json': ROOT / 'runtime/dependency.json',
    }
    for path in (ROOT / 'runtime/licenses').rglob('*'):
        if path.is_file():
            sources['licenses/' + path.relative_to(ROOT / 'runtime/licenses').as_posix()] = path
    for engine in ['whisper', 'sherpa']:
        for path in (ROOT / 'runtime' / engine).rglob('*'):
            if path.is_file():
                sources[path.relative_to(ROOT / 'runtime').as_posix()] = path
    with zipfile.ZipFile(release.files[1]) as archive:
        assert archive.testzip() is None, 'ZIP CRC verification failed'
        names = [item.filename for item in archive.infolist() if not item.is_dir()]
        assert len(names) == len(set(names)), 'Duplicate ZIP members'
        assert set(names) == set(sources) | {'portable.flag'}, f'Unexpected ZIP members: {names}'
        for name, path in sources.items():
            assert digest(archive.read(name)) == digest(path.read_bytes()), f'Stale ZIP file: {name}'
            extracted = release.portable / name
            assert digest(extracted.read_bytes()) == digest(path.read_bytes()), f'Stale extracted file: {name}'
        assert archive.read('portable.flag').startswith(b'VvU3 V2 portable mode;')
    report = {'passed': True, 'artifacts': checks, 'portable_members': sorted(names),
              'checks': ['manifest hashes and sizes', 'SHA256SUMS', 'ZIP CRC',
                         'exact member allowlist without user data or test tools',
                         'every packaged file matches current release input',
                         'extracted distribution matches ZIP inputs']}
    (ROOT / 'reports/release-integrity.json').write_text(
        json.dumps(report, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')
    print(json.dumps(report, ensure_ascii=False, indent=2))


if __name__ == '__main__':
    main()
