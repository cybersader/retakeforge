"""The first fourteen seconds of the delayed video after a new start of the app, in turns with an empty and with a warm
shader cache. The local log counts restarts, the screen shows the longest standstill, and both have to agree that it plays.
  freeze.py main,full,none 4"""
import json, re, sys, time
exec(open("longrun/undo.py").read().split('def px(X, Y)')[0].split('tools("xdotool", "mousemove", 1439, 899); fresh()')[0])
versions, pairs = sys.argv[1].split(","), int(sys.argv[2])
choices = {"startMode": "auto", "liveBeforeStart": "on", "liveCorner": "stay_up", "adjustOnTv": "on", "delaySeconds": "12", "videoFrom": "obs"}
def corner_there():
    """The white border on the left side of the live picture. Nothing in the test video is white."""
    row = grab(10, 1, 1060, 160, "10:1"); return any(min(row[i:i + 3]) > 200 for i in range(0, len(row) - 2, 3))
def quit_app(): app('for p in /proc/[0-9]*; do read -r c < $p/comm 2>/dev/null; [[ $c == retakeforge ]] && kill ${p#/proc/}; done; sleep 3')
rows = {(v, s): [] for v in versions for s in ("cold", "warm")}
tools("xdotool", "mousemove", 1439, 899)
# Every version in turns on this machine, each time in another order. Warm follows cold directly, with the same version.
order = [(v, s) for turn in range(pairs) for v in versions[turn % len(versions):] + versions[:turn % len(versions)] for s in ("cold", "warm")]
for n, (version, state) in enumerate(order):
    old = version == "main"
    f = app("find /rf/.local/share -name replay-settings.json").split(); quit_app()
    if state == "cold": app(f"cp /opt/{version} /usr/bin/retakeforge.new && mv /usr/bin/retakeforge.new /usr/bin/retakeforge")
    if f: app(f"printf '%s' '{json.dumps({'version': 1, 'settings': choices})}' > {f[0]}; chown 1000:1000 {f[0]}")
    if state == "cold": app("find /rf /tmp -xdev -depth -name 'mesa_shader_cache*' -exec rm -rf {} + 2>/dev/null")
    def cached(): return int(app("find /rf /tmp -xdev -path '*mesa_shader_cache*' -type f 2>/dev/null | wc -l"))
    kept = cached()
    fresh(); time.sleep(4); began_moving = moving(); key("Return", wait=0)
    time.sleep(9)
    log = f"/rf/gaps-{n}.log"
    subprocess.run(["docker", "exec", "-d", "--user", "1000:1000", "-e", "DISPLAY=:99", "rep-tools", "bash", "-c",
        f"ffmpeg -nostdin -hide_banner -f x11grab -draw_mouse 0 -framerate 30 -video_size 32x18 -i :99+84,69 -t 22 -vf freezedetect=n=0.0005:d=0.12 -f null - > {log} 2>&1"])
    time.sleep(3.2); held_files = cached()
    if not old: key("Return", wait=0)
    time.sleep(4); early = (moving(), corner_there()); time.sleep(5); middle = (moving(), corner_there()); time.sleep(7.5); late = (moving(), corner_there())
    if n < 2 * len(versions): shot(f"{version}-{state}")
    lines = app('find /rf -xdev -type f -name "replay.log*" 2>/dev/null | sort | xargs -r cat').splitlines(); run = re.search(r"run=(\w+)", lines[-1])[1]
    events = [(int(re.search(r"mono_us=(\d+)", l)[1]) / 1e6, re.search(r'code="?(\w+)', l)[1]) for l in lines if f"run={run}" in l and "event=page" in l and "code=" in l]
    first = next((t for t, c in events if c == "playback_playing"), None)
    if first is None: print(f"{version} {state}: nothing played", [c for _, c in events], flush=True); rows[version, state].append(None); continue
    seen = [(round(t - first, 2), c) for t, c in events if t > first and t <= first + 14 and c in ("freeze", "decoder_restart", "picture_lost", "drift", "playback_warming", "live_off_recovery", "live_on")]
    # The held picture or the waiting screen stands still until the video begins. Every later standstill counts.
    text = tools("cat", log, stdout=subprocess.PIPE).stdout.decode("utf-8", "replace")
    pauses = [(float(a), float(b)) for a, b in re.findall(r"freeze_start: ([\d.]+).*?freeze_duration: ([\d.]+)", text, re.S)][1:]
    longest = round(1000 * max([d for _, d in pauses], default=0))
    rows[version, state].append({"freeze": sum(c == "freeze" for _, c in seen), "restart": sum(c == "decoder_restart" for _, c in seen), "longest": longest, "over": sum(d > .25 for _, d in pauses)})
    print(f"{version} {state}: cache files {kept}, {held_files} at Play, {cached()} at the end, moves/corner early {early} middle {middle} late {late}, longest standstill {longest} ms, log:", " ".join(f"{t}:{c}" for t, c in seen) or "calm", flush=True)
for (version, state), all in rows.items():
    ok = [r for r in all if r]
    print(f"RESULT {version} {state}: {len(ok)} of {len(all)} played, with a freeze {sum(r['freeze'] > 0 for r in ok)}, with a player restart {sum(r['restart'] > 0 for r in ok)}, longest standstills {sorted(r['longest'] for r in ok)} ms")
