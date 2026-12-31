"""Opt-in, isolated 1080p HLS playback sample. Never inspect unrelated processes."""
import json
import statistics
import subprocess
import time

import psutil
import win32pdh as pdh
from regression_desktop import OUT, PROOF, app, invoke, portable, station, wait


def sample(page):
    root = psutil.Process(page.pid)
    tree = [root, *root.children(recursive=True)]
    prefixes = tuple(f'pid_{proc.pid}_' for proc in tree)
    query = pdh.OpenQuery()
    try:
        try:
            counter = pdh.AddEnglishCounter(query, r'\GPU Engine(*)\Utilization Percentage')
            pdh.CollectQueryData(query)
        except pdh.error:
            counter = None
        for proc in tree:
            proc.cpu_percent()
        rows = []
        for _ in range(12):
            time.sleep(1)
            cpu, private, gpu = 0, 0, None
            for proc in tree:
                try:
                    cpu += proc.cpu_percent()
                    private += proc.memory_info().private
                except psutil.NoSuchProcess:
                    continue
            if counter:
                try:
                    pdh.CollectQueryData(query)
                    values = pdh.GetFormattedCounterArray(counter, pdh.PDH_FMT_DOUBLE)
                    engines = [v for k, v in values.items() if k.startswith(prefixes) and k.endswith('_3D')]
                    if engines:
                        gpu = sum(engines)
                except pdh.error:
                    counter = None
            rows.append((cpu, private / 2**20, gpu))
        return {key: round(statistics.mean(v), 3) if None not in v else None
                for key, v in zip(['cpu_one_core_pct', 'private_MiB', 'sum_3D_engine_pct'], zip(*rows))}
    finally:
        pdh.CloseQuery(query)


def run():
    with portable(playback_only=True) as folder, station(folder) as server:
        subprocess.run(['ffmpeg', '-nostdin', '-loglevel', 'error', '-f', 'lavfi', '-i',
                        'testsrc2=size=1920x1080:rate=30', '-f', 'lavfi', '-i', 'anullsrc',
                        '-t', '32', '-c:v', 'libx264', '-preset', 'ultrafast', '-b:v', '10M',
                        '-g', '60', '-sc_threshold', '0', '-c:a', 'aac', '-f', 'hls',
                        '-hls_time', '2', '-hls_list_size', '0', 'hd.m3u8'], cwd=folder, check=True, timeout=75)
        server.files.update({p.name: p.read_bytes() for p in folder.glob('hd*.ts')})
        server.files['live.m3u8'] = (folder/'hd.m3u8').read_bytes()
        with app(folder) as page:
            wait(lambda: page.evaluate("!document.body.classList.contains('booting')"))
            assert invoke(page, 'import_text', text=f'#EXTM3U\n#EXTINF:-1,Fixture\n{server.base}/hd.m3u8') == 1
            page.evaluate('sourceAdded(1).then(()=>play(channels[0]))')
            status = lambda: invoke(page, 'status')['playback']
            wait(lambda: status()['position'] >= 3)
            before = status()
            data = sample(page)
            after = status()
            assert after['position'] - before['position'] > 11 and after['width'] == 1920
            data.update(sha256=PROOF, hwdec=after['hwdec'], dropped=after['dropped']-before['dropped'])
            print(data)
            (OUT/'resources.json').write_text(json.dumps(data, indent=2), encoding='utf8')


if __name__ == '__main__':
    run()
