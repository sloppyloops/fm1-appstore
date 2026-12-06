# SPDX-License-Identifier: MIT
"""picker.rs itself on a simulated unit (tests/sloppy_demo_host.rs) over the full catalog, if this checkout has one
(../serve-full): a home screen left alone, then moved along and to another page, must never fetch a thumbnail round and
round (a third time within 12 requests; on 2026-12-03 a home screen wanting more thumbnails than the slots fetched
three of them round and round, ~3 a second, and the keys starved)."""
from pathlib import Path
import subprocess
import sys
import tempfile
sys.path.insert(0, str(Path(__file__).resolve().parent))
from host import ROOT, build as host_build  # noqa: E402
from array import array  # noqa: E402

serve = ROOT.parent / 'serve-full'
if not (serve / 'index-p0.sig').exists():
    print('sloppy demo: no ../serve-full here, skipped')
    sys.exit(0)
subprocess.run(['make', '-s', '-C', str(ROOT), 'build/host/sloppy_demo_host', 'build/host/sloppy_demo_audio_host'], check=True)
# The default build has no sound previews (SLOPPY_AUDIO off since 2026-12-03); their tests run the audio build's host.
AUDIO_HOST = ROOT / 'build/host/sloppy_demo_audio_host'
with tempfile.TemporaryDirectory() as d:
    script = Path(d) / 'idle.txt'
    script.write_text('press PLAY\nwait 300\npress PLAY\nwait 20000\nturn SELECT 3\nwait 8000\nturn PRESET 1\nwait 8000\n')
    r = subprocess.run([ROOT / 'build/host/sloppy_demo_host', serve, script, Path(d) / 'out'], capture_output=True, text=True, timeout=600)
    print(r.stdout, end='')
    if r.returncode:
        sys.exit(r.stderr or 'sloppy demo FAILED')
    # The audio preview on a firmware's page (preview.rs and minimp3 with its caller's Work, as on the unit; the
    # host's DAC frees a half every 14.5 ms of model time): what it sends the DAC must be the clip as the mp3 app's
    # decoder (C minimp3's samples: tests/mp3_decoder_test.py) decodes it, resampled and scaled as preview.rs does;
    # while it plays the directory and the TCP buffers must stay as they were (the host checks at its end); and the
    # home screen after the page must be the home screen before it, pixel for pixel (its thumbnails come back).
    def last_frame(out):
        name = (out / 'frames.txt').read_text().split('\n')[-2].split()[0]
        return (out / 'frames' / name).read_bytes()

    def run(keys, out, host=ROOT / 'build/host/sloppy_demo_host'):
        script.write_text(f'keys: {keys}\n')
        r = subprocess.run([host, serve, script, out], capture_output=True, text=True, timeout=600)
        print(r.stdout, end='')
        if r.returncode:
            sys.exit(r.stderr or 'sloppy demo (preview) FAILED')
        return r.stdout
    # Pictures come in by themselves (by design): home drawn with its thumbnails still coming (skeletons), then nothing
    # pressed: each one drawn alone as it arrives, until the screen is exactly home with all of them
    # (tests/sloppy_screens_host.rs draws that from the catalog's files: build/host/sloppy-screens/real-home-popular).
    # The focused one's first two requests fail (a server error): it must be asked again, not left loading.
    import os
    ref_dir = Path(d) / 'ref'
    ref_dir.mkdir()
    subprocess.run([host_build('sloppy_screens_host'), ref_dir, serve], check=True, capture_output=True)
    want = (ref_dir / 'real-home-popular.ppm').read_bytes()
    alone = Path(d) / 'alone'
    # And as on a unit whose KNOB 1 always has a detent waiting (SLOPPY_DEMO_NOISE): input the home screen doesn't use
    # must not hold back its pictures or their drawing (2026-12-03, on a unit: they stayed loading until a key).
    os.environ['SLOPPY_DEMO_FAIL'] = 'sloop.qoi'
    os.environ['SLOPPY_DEMO_NOISE'] = '1'
    run('wait home; wait idle; wait 6000; rec', alone)
    del os.environ['SLOPPY_DEMO_FAIL'], os.environ['SLOPPY_DEMO_NOISE']
    names = [l.split()[0] for l in (alone / 'frames.txt').read_text().splitlines() if l.strip()]
    shots = [(alone / 'frames' / n).read_bytes() for n in names]
    if shots[-1] != want:
        diff = sum(x != y for x, y in zip(shots[-1], want))
        sys.exit(f'sloppy demo: home with no key pressed did not end as home with all its pictures ({diff} bytes differ)')
    # It got there by itself: the screens before it (after the first home paint, no key since) were home still loading.
    if not any(f != want for f in shots[-6:-1]):
        sys.exit('sloppy demo: home was never drawn with its pictures still coming')
    if (alone / 'log.txt').read_text().count('thumbnail sloop: failed') != 2:
        sys.exit('sloppy demo: the failing thumbnail was not asked again after each failure')
    if 'on screen' not in (alone / 'log.txt').read_text():
        sys.exit('sloppy demo: no picture logged as drawn after it came')
    print(f'sloppy demo: pictures came in by themselves, KNOB 1 noisy ({len(shots)} frames, the last home with all of '
          f'them; sloop.qoi failed twice and came on its retry)')
    # The default build: a page with a sound opens with none (no clip fetched, no strip).
    quiet = Path(d) / 'quiet'
    run('wait home; wait idle; wait 1000; play; wait 4000; rec; wait home; wait idle; rec', quiet)
    if 'preview_start' in (quiet / 'events.txt').read_text() or 'preview:' in (quiet / 'log.txt').read_text():
        sys.exit('sloppy demo: the default build fetched or played a sound preview')
    before = Path(d) / 'home'
    run('wait home; wait idle; wait 2000; rec', before, AUDIO_HOST)
    page = Path(d) / 'page'
    said = run('wait home; wait idle; wait 1000; play; wait 9000; rec; wait home; wait idle; wait 2000; rec', page, AUDIO_HOST)
    if last_frame(before) != last_frame(page):
        sys.exit('sloppy demo: the home screen after a page with a preview is not the one before it')
    started = [l.split()[2] for l in (page / 'events.txt').read_text().splitlines() if l.split()[1:2] == ['preview_start']]
    if len(started) != 1 or 'directory and TCP buffers untouched' not in said:
        sys.exit(f'sloppy demo: one preview expected on the page, its RAM checked: {started}')
    fid = started[0]
    sent = array('i', (page / f'preview-{fid}.raw').read_bytes())
    ref = Path(d) / 'ref.pcm'
    info = subprocess.run([host_build('mp3_decoder_host'), serve / f'{fid}.mp3', ref], capture_output=True, text=True, check=True).stdout
    hz, channels = int(info.split()[0]), int(info.split()[2])
    pcm = array('h', ref.read_bytes())
    if channels != 1 or len(pcm) % 576:
        sys.exit(f'sloppy demo: {fid}.mp3 is not mono MPEG-2 ({info.strip()})')
    # preview.rs: each DAC frame takes the sample at pos (16.16), which steps by hz/DAC rate; a frame used up starts
    # the next at 0; samples x 256 (the MASTER pot at its top, as the simulated unit has it: full scale), faded in over
    # the first RAMP frames (no step at the start), both channels; then silence.
    RAMP = 512
    step = ((hz * 544) << 16) // 24_000_000
    base, at, pos = [], 0, 0
    while at < len(pcm):
        i = pos >> 16
        if i >= 576:
            at, pos = at + 576, 0
            continue
        base.append(pcm[at + i])
        pos += step

    def gained(k, s, fade_from=None):
        g = 32768 * min(k, RAMP) // RAMP
        if fade_from is not None and k >= fade_from:
            g = g * max(0, RAMP - (k - fade_from)) // RAMP
        return (s * g) >> 7
    want = [gained(k, s) for k, s in enumerate(base)]
    got = sent[0::2]
    if list(sent[0::2]) != list(sent[1::2]) or len(got) < len(want) or list(got[:len(want)]) != want or any(got[len(want):]):
        bad = next((k for k, (a, b) in enumerate(zip(got, want)) if a != b), min(len(got), len(want)))
        sys.exit(f'sloppy demo: the preview of {fid} sent other samples than its clip decodes to (first at frame {bad} '
                 f'of {len(want)}, {len(got)} sent)')
    # The steps between samples: at the start (the fade in) no bigger than the clip's own anywhere.
    steps = lambda xs: max((abs(b - a) for a, b in zip(xs, xs[1:])), default=0)
    clip_step = steps(want[RAMP:])
    if abs(got[0]) > 256 or steps(got[:RAMP + 1]) > clip_step:
        sys.exit(f'sloppy demo: the preview starts with a step ({got[0]}, {steps(got[:RAMP + 1])} > {clip_step})')
    # Cut short by REC about 1.8 s in: faded out over RAMP frames from a half's start, then silent (two halves at least),
    # never a step bigger than the clip's own.
    cut = Path(d) / 'cut'
    run('wait home; wait idle; wait 1000; play; wait 2000; rec; wait home; wait idle; wait 1000; rec', cut, AUDIO_HOST)
    started = [l.split()[2] for l in (cut / 'events.txt').read_text().splitlines() if l.split()[1:2] == ['preview_start']]
    if started != [fid]:
        sys.exit(f'sloppy demo: the cut run played {started}, not {fid}')
    sent = array('i', (cut / f'preview-{fid}.raw').read_bytes())[0::2]
    half = 640
    # stop(): the next free half faded out, then two silent halves (both halves silent), then done: the fade is the
    # third half from the end.
    fade = len(sent) - 3 * half
    if not (fade > RAMP and list(sent[:fade]) == want[:fade]
            and all(sent[k] == gained(k, base[k], fade) for k in range(fade, fade + RAMP + 1))):
        bad = next((k for k in range(len(sent)) if (sent[k] != want[k] if k < fade else sent[k] != gained(k, base[k], fade))), None)
        print(f'sloppy demo: cut: fade expected from {fade}, first other sample at {bad}')
        fade = None
    if fade is None or any(sent[fade + RAMP:]) or len(sent) >= len(want) or not any(sent[fade:fade + RAMP]):
        sys.exit(f'sloppy demo: the cut preview did not fade out and go silent ({len(sent)} frames sent, fade at {fade})')
    if steps(sent[fade - 1:]) > clip_step:
        sys.exit(f'sloppy demo: a step of {steps(sent[fade - 1:])} at the cut (the clip\'s biggest {clip_step})')
    print(f'sloppy demo: preview cut at frame {fade}: faded out over {RAMP} frames, then {len(sent) - fade - RAMP} silent; '
          f'biggest step at the start {steps(got[:RAMP + 1])}, at the cut {steps(sent[fade - 1:])}, in the clip {clip_step}')
    late = next((l for l in said.splitlines() if l.startswith(f'preview {fid}:')), '')
    print(f'sloppy demo: preview {fid}: {len(want)} DAC frames as decoded ({len(pcm)} samples at {hz} Hz), '
          f'home screen the same after the page; {late}')
    # The test build's first unattended install script on a unit (2026-12-03), which stopped for good on the
    # firmware's page (its `wait idle` never ended there): it must now install DrumLab and restart.
    script.write_text('keys: wait home; type drum; wait idle; play; wait idle; hold play 1500; wait 90000\n')
    r = subprocess.run([ROOT / 'build/host/sloppy_demo_host', serve, script, Path(d) / 'out'], capture_output=True, text=True, timeout=900)
    print(r.stdout, end='')
    if r.returncode or 'reset after the install' not in r.stdout or 'ev=install&fw=drumlab' not in r.stdout:
        sys.exit(r.stderr or 'sloppy demo: the test-install script did not install drumlab')
    # Self-install (selfinstall.rs) from RAM with install=1: the catalog's picker kept in a slot, checking as the
    # bootloader checks it, with the WiFi settings.
    if (serve / 'picker-fm1.sig').exists():
        script.write_text('settings: install=1\nkeys: wait home; wait 2000\n')
        r = subprocess.run([ROOT / 'build/host/sloppy_demo_host', serve, script, Path(d) / 'out'], capture_output=True, text=True, timeout=900)
        print(r.stdout, end='')
        if r.returncode or 'checks as the bootloader checks it' not in r.stdout or "ssid Some(\"studio\")" not in r.stdout:
            sys.exit(r.stderr or 'sloppy demo: self-install did not keep a picker that checks')
        # WiFi chosen on the unit (no network in the settings): the list, a password typed on the piano keys; kept
        # beside a stored copy (relocate::settings_at).
        script.write_text('settings: nossid\nkeys: wait home; play; type secretpw; play; wait home; wait 2000\n')
        r = subprocess.run([ROOT / 'build/host/sloppy_demo_host', serve, script, Path(d) / 'out', ROOT / 'build/fm1/sloppy-sfx.app'],
                           capture_output=True, text=True, timeout=900)
        print(r.stdout, end='')
        if r.returncode or 'kept network beside it' not in r.stdout:
            sys.exit(r.stderr or 'sloppy demo: the network chosen on the unit was not kept')

    # Boot v2 (fm1-bootloader docs/BOOT-V2.md): the picker started by the bootloader from its slot
    # (SLOPPY_DEMO_FROM: the retained area's SLB2 word), the copy there on trial: it confirms itself once a screen
    # waits for keys and it has been up 5 s, and the head says so; Settings (GLO) turns the splash off and early updates
    # on, kept beside the copy for the bootloader; "Remove SloppyLoops" (hold PLAY) erases the copies and resets.
    sfx = ROOT / 'build/fm1/sloppy-sfx.app'
    if sfx.exists():
        os.environ['SLOPPY_DEMO_FROM'] = '0xBD000'
        os.environ['SLOPPY_DEMO_TRIAL'] = '1'
        out = Path(d) / 'trial'
        out.mkdir(exist_ok=True)
        script.write_text('keys: wait home; wait 6000; rec\n')
        r = subprocess.run([ROOT / 'build/host/sloppy_demo_host', serve, script, out, sfx], capture_output=True, text=True, timeout=900)
        print(r.stdout, end='')
        log = (out / 'log.txt').read_text()
        if r.returncode or 'ON TRIAL' not in log or 'boot: confirmed: yes' not in log or 'slot 1 head: generation 2, version 13, confirmed, tries used 1' not in r.stdout:
            sys.exit(r.stderr or 'sloppy demo: the copy on trial did not confirm itself')
        print('sloppy demo: boot v2: started on trial from slot B, confirmed itself; the head says confirmed')
        del os.environ['SLOPPY_DEMO_TRIAL']
        out = Path(d) / 'settings'
        out.mkdir(exist_ok=True)
        script.write_text('keys: wait home; glo; play; next; play; wait 1000; rec; wait 2000; rec\n')
        r = subprocess.run([ROOT / 'build/host/sloppy_demo_host', serve, script, out, sfx], capture_output=True, text=True, timeout=900)
        print(r.stdout, end='')
        if r.returncode or 'slot 1 boot settings: splash false, early true, failed 0' not in r.stdout:
            sys.exit(r.stderr or 'sloppy demo: Settings did not keep the splash off and early updates on')
        print('sloppy demo: boot v2: Settings kept splash off, early updates on, beside the copy')
        out = Path(d) / 'remove'
        out.mkdir(exist_ok=True)
        script.write_text('keys: wait home; glo; prev; play; hold play 1500; wait 3000; play; wait 10000\n')
        r = subprocess.run([ROOT / 'build/host/sloppy_demo_host', serve, script, out, sfx], capture_output=True, text=True, timeout=900)
        print(r.stdout, end='')
        log = (out / 'log.txt').read_text()
        if r.returncode or 'remove: done' not in log or 'slot 1 head' in r.stdout or 'reset after the install' not in r.stdout:
            sys.exit(r.stderr or 'sloppy demo: Remove SloppyLoops did not erase the copy and reset')
        print('sloppy demo: boot v2: Remove SloppyLoops erased the copy and reset into the firmware')
        # A firmware that needs the store's room (aether: its footprint covers both slots): the Install hold opens one
        # clear screen ("Installing it removes the store."); REC changes nothing, PLAY erases the copies and installs.
        for case, keys in (('keep', 'rec; wait 2000; rec'), ('remove', 'play; wait 90000')):
            out = Path(d) / f'noroom-{case}'
            out.mkdir(exist_ok=True)
            script.write_text(f'keys: wait home; type aether; wait idle; play; wait idle; hold play 1500; wait 3000; {keys}\n')
            r = subprocess.run([ROOT / 'build/host/sloppy_demo_host', serve, script, out, sfx], capture_output=True, text=True, timeout=900)
            print(r.stdout, end='')
            log = (out / 'log.txt').read_text()
            if r.returncode or 'picker: no free slot' not in log:
                sys.exit(r.stderr or f'sloppy demo: no-room {case}: aether did not reach the no-room screen')
            if case == 'keep' and ('aether: failed 3022' not in log or 'its slots erased' in log or 'slot 1 head' not in r.stdout
                                   or 'reset after the install' in r.stdout):
                sys.exit('sloppy demo: no-room back: REC on the no-room screen changed something')
            if case == 'remove' and ('its slots erased' not in log or 'reset after the install' not in r.stdout or 'slot 1 head' in r.stdout):
                sys.exit('sloppy demo: no-room install: PLAY did not erase the copies and install')
        print('sloppy demo: boot v2: no-room firmware: one screen; REC: nothing changed; PLAY: erased, installed')
        # ...also with no working WiFi (Settings from the WiFi problem screen, GLO): the network not heard every time.
        os.environ['SLOPPY_DEMO_JOIN'] = '1,1,1,1,1,1'
        out = Path(d) / 'remove-offline'
        out.mkdir(exist_ok=True)
        script.write_text('keys: wait home; glo; prev; play; hold play 1500; wait 3000; play; wait 10000\n')
        r = subprocess.run([ROOT / 'build/host/sloppy_demo_host', serve, script, out, sfx], capture_output=True, text=True, timeout=900)
        del os.environ['SLOPPY_DEMO_JOIN']
        print(r.stdout, end='')
        log = (out / 'log.txt').read_text()
        if r.returncode or 'remove: done' not in log or 'slot 1 head' in r.stdout or 'catalog: page 0' in log:
            sys.exit(r.stderr or 'sloppy demo: Remove SloppyLoops was not reachable without the catalog')
        print('sloppy demo: boot v2: Remove SloppyLoops from the WiFi problem screen (no catalog): erased, reset')
        # An update by itself: a newer picker in the catalog (17: one past this build's VERSION_NUM). On this unit SLOOP keeps its data in slot A, so there's
        # no second slot to fall back on: a release not marked stable waits; a stable one (all units) counts down and
        # goes into the running copy's own slot, on trial, then restarts into it; a stopped one: nothing.
        key = ROOT.parent / 'keys/dev-catalog.seed'
        if key.exists():
            upd = Path(d) / 'serve-upd'
            upd.mkdir(exist_ok=True)
            for f in serve.iterdir():
                if not (upd / f.name).exists():
                    (upd / f.name).symlink_to(f)
            for name in ('picker-fm1.bin', 'picker-fm1.sig', 'picker-fm1.roll'):
                if (upd / name).is_symlink() or (upd / name).exists():
                    (upd / name).unlink()
            cat = [sys.executable, str(ROOT / 'tools/sloppy_catalog.py'), '--key', str(key)]
            for roll, expect in (('1000', 'update: not now: no fall back'), ('1000,stable', 'restart into the picker'),
                                 ('1000,stable,stopped', 'update: not now: stopped')):
                subprocess.run(cat + ['--picker', str(sfx), '17', str(upd), '--rollout', roll], check=True, capture_output=True)
                out = Path(d) / f'update-{roll}'
                out.mkdir(exist_ok=True)
                script.write_text('keys: wait home; wait 2000; rec\n')
                r = subprocess.run([ROOT / 'build/host/sloppy_demo_host', upd, script, out, sfx], capture_output=True, text=True, timeout=900)
                print(r.stdout, end='')
                log = (out / 'log.txt').read_text()
                if r.returncode or (expect not in r.stdout and expect not in log):
                    sys.exit(r.stderr or f'sloppy demo: update with rollout {roll}: wanted {expect!r}')
                if roll == '1000,stable' and 'slot 1 head: generation 3, version 17, on trial, tries used 0' not in r.stdout:
                    sys.exit('sloppy demo: the update was not written on trial')
            print('sloppy demo: boot v2: updates: not stable + no second slot: waits; stable: countdown, on trial, restart; stopped: none')
        del os.environ['SLOPPY_DEMO_FROM']

    # The WiFi's problems (why.rs), each on its screen with what to do: a wrong password (PLAY: type it again), too far
    # (PLAY: try again), not found (SELECT: another network from the list), then joined; the log says each why.
    os.environ['SLOPPY_DEMO_JOIN'] = '4,5,1,0'
    wifi = Path(d) / 'wifi'
    said = run('wait home; play; type secretpw; play; wait home; play; wait home; sel +1; wait home; play; type secretpw; play; wait home; wait 2000; rec', wifi)
    del os.environ['SLOPPY_DEMO_JOIN']
    log = (wifi / 'log.txt').read_text()
    whys = [l.split('why ')[1].split()[0] for l in log.splitlines() if 'failed: WiFi, why' in l]
    joins = [l for l in said.splitlines() if l.startswith('join ')]
    if whys != ['4', '5', '1'] or len(joins) != 4 or 'catalog: page 0' not in log:
        sys.exit(f'sloppy demo: the WiFi problems went otherwise: whys {whys}, {len(joins)} joins')
    print(f'sloppy demo: WiFi problems: wrong password (typed again), too far (tried again), not found (another picked), then joined')
    # A sign-in page where the catalog should be (its HTML, then a redirect): "needs a sign-in page", PLAY tries again.
    # Then the catalog unreachable, and another network chosen from the problem screen: the stack moved to it (renew).
    for how in ('html', '302'):
        os.environ['SLOPPY_DEMO_PORTAL'] = f'{how}:3'
        portal = Path(d) / f'portal-{how}'
        run('wait home; play; wait home; wait 2000; rec', portal)
        del os.environ['SLOPPY_DEMO_PORTAL']
        log = (portal / 'log.txt').read_text()
        if 'why 13' not in log or 'catalog: page 0' not in log:
            sys.exit(f'sloppy demo: a sign-in page ({how}) was not said as one, or the retry did not load the catalog')
    os.environ['SLOPPY_DEMO_PORTAL'] = 'html:3'
    other = Path(d) / 'other'
    said = run('wait home; sel +1; wait home; play; type secretpw; play; wait home; wait 2000; rec', other)
    del os.environ['SLOPPY_DEMO_PORTAL']
    log = (other / 'log.txt').read_text()
    if 'why 13' not in log or 'catalog: page 0' not in log or len([l for l in said.splitlines() if l.startswith('join ')]) != 2:
        sys.exit('sloppy demo: another network after a sign-in page did not reach the catalog')
    print('sloppy demo: sign-in pages (HTML, redirect) said as such; another network picked after one reached the catalog')
