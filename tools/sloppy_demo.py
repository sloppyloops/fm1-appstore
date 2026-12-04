#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Records the picker's demo: tests/sloppy_demo_host.rs (the picker's screens, catalog and install code over a real
catalog, a model clock, a key script) into PNG frames and JSON for a video.

  tools/sloppy_demo.py [SCRIPT] [--serve DIR] [--out DIR]

OUT/frames/NNNNN.png (240 x 240), OUT/frames.json [{"file", "t_ms"}] (each shown from t_ms until the next),
OUT/events.json [{"t_ms", "event": "preview_start"|"preview_stop"|"preview_end"|"reset", "id", "file", "clip_ms"}]:
the audio to mix (the previews are the catalog's own MP3s; the picker makes no other sounds)."""
import argparse
import json
import os
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BITRATES = {1: [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320],
            2: [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160]}
RATES = {3: [44100, 48000, 32000], 2: [22050, 24000, 16000], 0: [11025, 12000, 8000]}


def mp3_ms(path):
    """The clip's length: its frames counted (layer III, CBR or VBR)."""
    b = open(path, 'rb').read()
    i, ms = 0, 0.0
    if b[:3] == b'ID3':
        i = 10 + ((b[6] & 127) << 21 | (b[7] & 127) << 14 | (b[8] & 127) << 7 | (b[9] & 127))
    while i + 4 <= len(b):
        h = int.from_bytes(b[i:i + 4], 'big')
        if h >> 21 != 0x7FF:
            i += 1
            continue
        ver, layer = (h >> 19) & 3, (h >> 17) & 3
        br_i, sr_i, padding = (h >> 12) & 15, (h >> 10) & 3, (h >> 9) & 1
        if layer != 1 or ver == 1 or br_i in (0, 15) or sr_i == 3:
            i += 1
            continue
        rate = RATES[ver][sr_i]
        br = BITRATES[1 if ver == 3 else 2][br_i] * 1000
        samples = 1152 if ver == 3 else 576
        size = samples // 8 * br // rate + padding
        ms += samples * 1000 / rate
        i += max(size, 1)
    return round(ms)


def main():
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument('script', nargs='?', default=os.path.join(ROOT, 'tools/sloppy_demo.txt'))
    a.add_argument('--serve', default=os.path.join(os.path.dirname(ROOT), 'serve-full'))
    a.add_argument('--out', default=os.path.join(os.path.dirname(ROOT), 'demo'))
    o = a.parse_args()
    host = os.path.join(ROOT, 'build/host/sloppy_demo_host')
    subprocess.run(['make', '-s', '-C', ROOT, 'build/host/sloppy_demo_host'], check=True)
    r = subprocess.run([host, o.serve, o.script, o.out], capture_output=True, text=True)
    sys.stdout.write(r.stdout)
    if r.returncode:
        sys.exit(r.stderr or 'demo FAILED')
    from PIL import Image
    frames = []
    for line in open(os.path.join(o.out, 'frames.txt')):
        name, t = line.split()
        ppm = os.path.join(o.out, 'frames', name)
        png = ppm[:-4] + '.png'
        Image.open(ppm).save(png)
        os.remove(ppm)
        frames.append({'file': 'frames/' + os.path.basename(png), 't_ms': int(t)})
    events, playing = [], {}
    for line in open(os.path.join(o.out, 'events.txt')):
        w = line.split()
        if not w:
            continue
        t, what = int(w[0]), w[1]
        e = {'t_ms': t, 'event': what}
        if what.startswith('preview'):
            fid = w[2]
            f = os.path.join(o.serve, fid + '.mp3')
            e.update(id=fid, file=f)
            if what == 'preview_start':
                e['clip_ms'] = mp3_ms(f)
                playing[fid] = e
            else:
                s = playing.pop(fid, None)
                if s and s['t_ms'] + s['clip_ms'] < t:
                    # It had ended by itself (the picker plays a preview once).
                    e = {'t_ms': s['t_ms'] + s['clip_ms'], 'event': 'preview_end', 'id': fid, 'file': f}
        events.append(e)
    for fid, s in playing.items():
        events.append({'t_ms': s['t_ms'] + s['clip_ms'], 'event': 'preview_end', 'id': fid, 'file': s['file']})
    events.sort(key=lambda e: e['t_ms'])
    json.dump(frames, open(os.path.join(o.out, 'frames.json'), 'w'), indent=1)
    json.dump({'note': "audio to mix: the catalog's preview MP3s (each played once, from its start); the picker has no UI sounds",
               'events': events}, open(os.path.join(o.out, 'events.json'), 'w'), indent=1)
    os.remove(os.path.join(o.out, 'frames.txt'))
    os.remove(os.path.join(o.out, 'events.txt'))
    print(f'demo: {len(frames)} PNG frames, {len(events)} audio events in {o.out}')


if __name__ == '__main__':
    main()
