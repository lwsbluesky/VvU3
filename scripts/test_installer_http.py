"""Run the installed binaries from the NSIS payload without replacing an existing install."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
import zipfile

from regression_desktop import ROOT, VERSION, app, invoke, station, wait
from test_http_open import exercise
from test_recording import check_file


class InstallerDirectory(tempfile.TemporaryDirectory):
    def cleanup(self):
        # The GPU driver can hold its shader cache briefly after WebView exits.
        # Retry sharing violations only, and still fail if the lock persists.
        deadline = time.monotonic() + 10
        while True:
            try:
                return super().cleanup()
            except PermissionError as error:
                if getattr(error, 'winerror', None) != 32 or time.monotonic() >= deadline:
                    raise
                time.sleep(.25)


def installed_recording(folder):
    profile = folder/'录像测试'
    profile.mkdir()
    with station(profile, speech=True) as srv, app(folder, env_overrides={'LOCALAPPDATA': str(profile)}) as page:
        js = page.evaluate
        wait(lambda: js("sourceData && !isLoading && performance.getEntriesByName('catalog-ready').length"))
        assert not invoke(page, 'status')['portable']
        assert invoke(page, 'import_text', text=f'A,{srv.base}/a.m3u8') == 1
        js('sourceAdded(1).then(()=>play(channels[0]))')
        wait(lambda: js("videoReady() && !$('record-video').disabled"))
        js("$('record-video').click()")
        wait(lambda: invoke(page, 'status')['playback']['recording_seconds'] >= 3)
        recordings = list((profile/'VvU3-V2/recordings').glob('*.mkv'))
        assert len(recordings) == 1 and js("$('record-notice').hidden")
        assert invoke(page, 'get_settings')['default_recording_dir'] == str(recordings[0].parent)
        js("action('stop')")
        wait(lambda: not invoke(page, 'status')['playback']['recording'])
        check_file(recordings[0], minimum=2, maximum=9)
        assert not (folder/'data').exists()
        print('PASS: installed default directory matches the saved video without a path prompt', flush=True)


def main():
    if os.environ.get('VVU3_QA_PUBLISHED') != '1':
        raise SystemExit('Use regression_background.py --published --cases test_installer_http')
    seven_zip = shutil.which('7z') or Path(os.environ['ProgramFiles'])/'7-Zip/7z.exe'
    stem = f'VvU3-V{VERSION}'
    dist = ROOT/'dist'
    with InstallerDirectory(prefix='VVU3 安装测试 ', dir=ROOT/'.tools/temp') as temp:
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
        installed_recording(folder)


if __name__ == '__main__':
    main()
