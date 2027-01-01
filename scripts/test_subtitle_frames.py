"""Opt-in pixel test for libmpv, using the same inactive desktop as other tests."""
import os
import subprocess
from pathlib import Path
from PIL import Image

ROOT = Path(__file__).resolve().parents[1]
out = Path(os.environ['VVU3_QA_OUT']) / 'subtitle-frames'
out.mkdir(exist_ok=True)
video = out / 'black.mp4'
subprocess.run(['ffmpeg', '-nostdin', '-loglevel', 'error', '-f', 'lavfi', '-i',
                'color=size=640x360:rate=25:duration=10', '-c:v', 'libx264', '-y', str(video)],
               check=True, timeout=20)
subprocess.run([str(ROOT/'target/debug/examples/playback-smoke.exe'), str(ROOT/'runtime/libmpv-2.dll'), str(video)],
               cwd=out, env={**os.environ, 'VVU3_QA_SUBTITLE_FRAMES': '1'}, check=True, timeout=25)
for name, region in [('bottom', (.2, .6, .8)), ('right', (.7, .4, 1)),
                     ('left', (0, .5, .35)), ('center', (.25, .5, .75)),
                     ('mixed', (.05, .5, .95)), ('only', (.05, .5, .95)),
                     ('waiting', None), ('cleared', None)]:
    img = Image.open(out/(name+'.png')).convert('RGB')
    w, h = img.size
    box = img.convert('L').point(lambda v: 255 if v > 60 else 0).getbbox()
    print(name, (w, h), box)
    if region is None:
        assert box is None, 'stale overlay'
        continue
    assert box, 'empty subtitle'
    x, y, right = region
    assert x*w-1 <= box[0] < box[2] <= right*w+1
    assert abs((box[1] + box[3]) / 2 - y*h) <= .025*h, (name, box, y*h)
    colors = list(img.crop(box).getdata())
    assert any(min(pixel) > 170 for pixel in colors) == (name != 'only'), 'original visibility'
    assert any(g-r > 45 and b-r > 30 for r, g, b in colors), 'missing translation'
    if name == 'mixed':
        lines = [colors[i:i+box[2]-box[0]] for i in range(0, len(colors), box[2]-box[0])]
        original = [i for i,row in enumerate(lines) if any(min(p) > 170 for p in row)]
        translation = [i for i,row in enumerate(lines) if any(g-r > 45 and b-r > 30 for r,g,b in row)]
        assert max(original) < min(translation) and len(translation) > 1.5 * len(original)
