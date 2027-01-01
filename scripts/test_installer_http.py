"""Run the installed binaries from the NSIS payload without replacing an existing install."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import zipfile

from regression_desktop import ROOT, VERSION
from test_http_open import exercise


def main():
    if os.environ.get('VVU3_QA_PUBLISHED') != '1':
        raise SystemExit('Use regression_background.py --published --cases test_installer_http')
    seven_zip = shutil.which('7z') or Path(os.environ['ProgramFiles'])/'7-Zip/7z.exe'
    stem = f'VvU3-V{VERSION}'
    dist = ROOT/'dist'
    with tempfile.TemporaryDirectory(prefix='VVU3 安装测试 ', dir=ROOT/'.tools/temp') as temp:
        folder = Path(temp)
        subprocess.run([seven_zip, 'x', '-y', '-o' + temp, dist/(stem + '-Setup.exe')],
                       check=True, stdout=subprocess.DEVNULL, timeout=60)
        files = {p.relative_to(folder).as_posix().lower(): p for p in folder.rglob('*')
                 if p.is_file() and not p.relative_to(folder).parts[0].startswith('$')}
        with zipfile.ZipFile(dist/(stem + '-Portable.zip')) as archive:
            expected = {name.lower(): name for name in archive.namelist() if name != 'portable.flag'}
            assert files.keys() == expected.keys()
            for path, name in expected.items():
                data = files[path].read_bytes()
                if path == 'vvu3.exe':
                    # Normalize only the comparison copy, never the installed EXE.
                    assert data.count(b'__TAURI_BUNDLE_TYPE_VAR_NSS') == 1
                    data = data.replace(b'__TAURI_BUNDLE_TYPE_VAR_NSS', b'__TAURI_BUNDLE_TYPE_VAR_UNK')
                assert data == archive.read(name), name
        print('PASS: NSIS and ZIP payloads match:', len(files), 'files', flush=True)
        exercise(folder, installed=True)
        assert (folder/'test-local/VvU3-V2/sources.json').is_file()


if __name__ == '__main__':
    main()
