"""Run local Windows regression cases on an inactive desktop (requires pywin32)."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import time
import uuid

import win32api
import win32con
import win32event
import win32process
import win32service

ROOT = Path(__file__).resolve().parents[1]
CASES = ['test_ai_engine', 'test_offline_engine', 'test_release_retention',
         'test_ui_restore', 'regression_desktop', 'regression_parity',
         'regression_startup_sources', 'test_browse_live', 'test_source_manager',
         'test_mouse_playback', 'test_switch_audio', 'test_playback_controls',
         'test_floating_window', 'test_programme_controls', 'test_subtitle_setup',
         'test_caption_pipeline', 'test_native_switch', 'test_bilingual_live',
         'test_live_controls', 'test_http_open', 'test_logo_archive', 'test_subtitle_targets',
         'test_recording']


def launch():
    # SW_HIDE alone is insufficient: Tauri shows its window after initialization.
    # Never switch desktops or fall back to running in the interactive session.
    name = 'VvuQA-' + uuid.uuid4().hex
    desktop = win32service.CreateDesktop(name, 0, 0x1ff, None)
    try:
        info = win32process.STARTUPINFO()
        info.lpDesktop = name
        info.dwFlags = win32con.STARTF_USESHOWWINDOW
        info.wShowWindow = win32con.SW_HIDE
        cmd = [sys.executable, '-B', '-X', 'utf8', str(Path(__file__).resolve()),
               '--desktop', name, *sys.argv[1:]]
        process, thread, *_ = win32process.CreateProcess(
            None, subprocess.list2cmdline(cmd), None, None, False,
            subprocess.CREATE_NO_WINDOW, None, str(ROOT), info)
        thread.Close()
        try:
            win32event.WaitForSingleObject(process, win32event.INFINITE)
            return win32process.GetExitCodeProcess(process)
        finally:
            process.Close()
    finally:
        desktop.CloseDesktop()


def run(args):
    desktop = win32service.GetThreadDesktop(win32api.GetCurrentThreadId())
    current = win32service.GetUserObjectInformation(desktop, win32con.UOI_NAME)
    if not current.startswith('VvuQA-') or current != args.desktop:
        return 2
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    version = json.loads((ROOT/'src-tauri/tauri.conf.json').read_text(encoding='utf-8-sig'))['version']
    runtime = ROOT / (f'dist/VvU3-V{version}-Portable' if args.published else 'target/release')
    params = {'test_ai_engine': [runtime/'vvu3-ai-engine.exe'],
              'test_offline_engine': [runtime]}
    env = {k:v for k,v in os.environ.items() if not k.upper().startswith(('VVU3_', 'WEBVIEW2_'))}
    env.update(VVU3_QA_OUT=str(out), VVU3_QA_PUBLISHED=str(int(args.published)))
    report = {'published': args.published, 'cases': {}}
    for case in args.cases or CASES:
        before = time.monotonic()
        with (out/(case+'.log')).open('wb') as log:
            result = subprocess.run([sys.executable, '-B', '-X', 'utf8', ROOT/'scripts'/(case+'.py'),
                                     *params.get(case, [])], cwd=ROOT, env=env, stdin=subprocess.DEVNULL,
                                    stdout=log, stderr=subprocess.STDOUT, creationflags=subprocess.CREATE_NO_WINDOW)
        report['cases'][case] = {'exit': result.returncode, 'seconds': round(time.monotonic()-before, 2)}
        (out/'summary.json').write_text(json.dumps(report, indent=2), encoding='utf8')
    return int(any(case['exit'] for case in report['cases'].values()))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--published', action='store_true')
    parser.add_argument('--desktop', help=argparse.SUPPRESS)
    parser.add_argument('--cases', nargs='+', choices=CASES + ['test_installer_http', 'test_subtitle_frames', 'test_subscription_replay', 'benchmark_tune', 'benchmark_resources', 'benchmark_captions'])
    args = parser.parse_args()
    if args.desktop:
        sys.exit(run(args))
    status = launch()
    print('Background regression:', 'PASS' if status == 0 else 'FAIL', args.out)
    sys.exit(status)
