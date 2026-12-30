"""Memory and gaps of the delayed picture with the live picture in the corner, in the installed app.

  livecorner.py stay 30     the corner stays the whole time
  livecorner.py off 30      no corner, to compare with
  livecorner.py toggle 30   start, hold, play and stop again and again, so the live picture opens and closes each time

After "stay" and "off", twenty clips are saved and timed. APP_ENV sets variables for the app, for example
MALLOC_MMAP_THRESHOLD_= to turn its memory setting off. KINDS=1 lists the kinds of memory every minute.
"""
import json, os, re, subprocess, sys, time
exec(open("longrun/camlong.py").read().split('"""A long practice with a camera')[0])
mode, minutes = sys.argv[1], float(sys.argv[2])
KILL = 'for p in /proc/[0-9]*; do read -r c < $p/comm 2>/dev/null; [[ $c == retakeforge ]] && kill ${p#/proc/}; done; sleep 4'
env = {"HOME": "/rf", "XDG_RUNTIME_DIR": "/rf/run", "DISPLAY": ":99", "GDK_BACKEND": "x11", "DBUS_SESSION_BUS_ADDRESS": "unix:path=/tmp/.X11-unix/bus", "PULSE_SERVER": "unix:/tmp/.X11-unix/pulse"}
# Settings of the memory allocator, as NAME=value separated by commas.
env.update(x.split("=", 1) for x in os.environ.get("APP_ENV", "").split(",") if x)
print("extra environment:", os.environ.get("APP_ENV") or "none")
settings = app("find /rf/.local/share -name replay-settings.json").split()
say("the length of the first delay was stored", bool(settings))
print("stored:", app(f"cat {settings[0]}"))
app(KILL)
choices = {"liveBeforeStart": "on", "liveCorner": {"stay": "stay_up", "off": "buffering_only", "toggle": "stay_up", "before": "stay_up", "blind": "stay_up"}[mode], "adjustOnTv": "on", "delaySeconds": "12", "videoFrom": "obs"}
app(f"printf '%s' '{json.dumps({'version': 1, 'settings': choices})}' > {settings[0]}; chown 1000:1000 {settings[0]}")
subprocess.run(["docker", "exec", "-d", "--user", "1000:1000", "-w", "/rf", *[a for k, v in env.items() for a in ("-e", f"{k}={v}")], "rep-app", "bash", "-c", "retakeforge --launcher replay >> /rf/app2.log 2>&1"])

def sender():
    """The connection to OBS ended with the app, so the test picture is sent again."""
    subprocess.run(["docker", "exec", "rep-tools", "bash", "-c", 'for p in /proc/[0-9]*; do tr "\\0" " " < $p/cmdline 2>/dev/null | grep -q "source.sh\\|ffmpeg.*rtmp" && kill ${p#/proc/}; done; true'])
    subprocess.run(["docker", "exec", "-d", "--user", "1000:1000", "-e", "HOME=/rf", "rep-tools", "bash", "/source.sh"])
def memory():
    """Private and shared memory in MB of the page, everything else of the app, and processor seconds of both."""
    text = app(r'''for p in /proc/[0-9]*; do read -r c < $p/comm 2>/dev/null || continue; case $c in WebKit*|retakeforge)
      m=$(awk '/^Pss:/{s+=$2}END{print s}' $p/smaps_rollup 2>/dev/null); t=$(sed 's/.*) //' $p/stat | awk '{print $12+$13}'); echo "$c $m $t";; esac; done''')
    page = rest = ticks = 0
    for line in text.splitlines():
        part = line.split()
        if len(part) != 3: continue
        ticks += int(part[2])
        if part[0].startswith("WebKitWebProc"): page += int(part[1]) // 1024
        else: rest += int(part[1]) // 1024
    return page, rest, ticks / 100
def kinds():
    """Where the memory of the page lies, in MB. `heap` is what programs and GStreamer ask for, `anon` everything without a file."""
    text = app(r'''for p in /proc/[0-9]*; do read -r c < $p/comm 2>/dev/null || continue; [[ $c == WebKitWebProc* ]] && cat $p/smaps; done''')
    sums, name = {}, ""
    for line in text.splitlines():
        head = re.match(r"^[0-9a-f]+-[0-9a-f]+ (\S+) \S+ \S+ (\d+)\s*(.*)$", line)
        if head:
            path = head[3]; name = "heap" if path == "[heap]" else path if path.startswith("[") else "shared" if re.search("memfd|/dev/shm|SYSV|deleted", path) else "files" if path else "anon"
        elif line.startswith("Pss:"): sums[name] = sums.get(name, 0) + int(line.split()[1])
    return ", ".join(f"{k} {v // 1024}" for k, v in sorted(sums.items(), key=lambda x: -x[1]) if v > 5000)
def corner_there():
    """The white border on the left side of the live picture. Nothing in the test video is white."""
    row = grab(10, 1, 1060, 160, "10:1"); return any(min(row[i:i + 3]) > 200 for i in range(0, len(row) - 2, 3))
def corner():
    a = grab(300, 160, 1090, 40, "50:20"); time.sleep(.4); b = grab(300, 160, 1090, 40, "50:20")
    return corner_there() and sum(abs(p - q) for p, q in zip(a, b)) / max(1, len(a)) > .3
say("the start screen is there", until(start_screen, 60)); sender(); time.sleep(6); shot(f"{mode}-start")
say("the picture before the start moves", moving())
if mode == "before": ok = moving()
else: click_start(); ok = steady(); say("the delayed picture plays", ok)
if not ok: shot("nothing-plays"); sys.exit(1)  # Without a picture, every number after this would be about nothing.
time.sleep(3); shot(f"{mode}-playing")
if mode in ("before", "blind"): pass
elif mode == "off": say("no live picture is in the corner", not corner_there())
else: say("the live picture is in the corner", until(corner, 40)); shot(f"{mode}-corner")

if mode == "toggle":
    end, n, first = time.time() + minutes * 60, 0, None
    while time.time() < end:
        n += 1
        if not open_menu(): shot("no-menu"); say(f"menu {n}", False); time.sleep(2); continue
        key("Down", "Down", wait=.4); time.sleep(1); key("Return", wait=1)
        if not until(start_screen, 15): shot("no-start"); say(f"start screen {n}", False); continue
        time.sleep(2); click_start(5); ok = until(lambda: lamp() == "live" and moving(), 25)
        if not ok: shot("not-playing"); say(f"plays {n}", False)
        time.sleep(5); page, rest, _ = memory(); first = first or page
        if n % 5 == 1 or not ok: print(f"round {n:3d}  page {page} MB, rest {rest} MB", flush=True)
    page, rest, _ = memory(); say(f"{n} rounds, page {first} MB after the first and {page} MB after the last", steady()); shot("toggle-end")
    sys.exit()

# The number of the picture in the corner of the test video changes with every picture. Whatever stands still for longer is a gap.
log = "/rf/gaps.log"
subprocess.run(["docker", "exec", "-d", "--user", "1000:1000", "-e", "DISPLAY=:99", "rep-tools", "bash", "-c",
    f"ffmpeg -nostdin -hide_banner -f x11grab -draw_mouse 0 -framerate 30 -video_size 32x18 -i :99+84,69 -t {minutes * 60} -vf freezedetect=n=0.0005:d=0.12 -f null - > {log} 2>&1"])
seen = []; began, last = time.time(), memory(); rows = [(0, *last)]
print(f"minute  0.0  page {last[0]} MB, rest {last[1]} MB", flush=True)
while time.time() - began < minutes * 60:
    time.sleep(min(60, max(1, minutes * 60 - (time.time() - began))))
    now = memory(); seen.append(moving() and start_screen() if mode == "before" else corner_there()); t = (time.time() - began) / 60
    print(f"minute {t:4.1f}  page {now[0]} MB, rest {now[1]} MB, corner {seen[-1]}, processor {100 * (now[2] - rows[-1][3]) / (60 * (t - rows[-1][0])):.0f}% of one core", flush=True)
    rows.append((t, *now))
    if len(rows) % 5 == 2 or os.environ.get("KINDS"): print(time.strftime("%H:%M:%S", time.gmtime()), end=" "); print("        kinds of memory:", kinds(), flush=True)
time.sleep(4); text = tools("cat", log, stdout=subprocess.PIPE).stdout.decode("utf-8", "replace")
gap_events = []
cur_start = None
for line in text.splitlines():
    ms = re.search(r"freeze_start:\s*([\d.]+)", line)
    if ms:
        cur_start = float(ms.group(1))
    md = re.search(r"freeze_duration:\s*([\d.]+)", line)
    if md:
        gap_events.append((cur_start if cur_start is not None else -1.0, float(md.group(1))))
        cur_start = None
gaps = sorted((d for _, d in gap_events), reverse=True)
over = [g for g in gaps if g > .25]
frames = re.findall(r"frame= *(\d+)", text)
print(f"gaps of the delayed picture on the screen: {len(gaps)} of 0.12 s or more, {len(over)} over 0.25 s, longest {gaps[:5]}, pictures looked at {frames[-1:] or 0}")
replay_log_text = app("find /rf -xdev -name 'replay.log*' -type f | sort | xargs cat 2>/dev/null || true")
log_entries = []
for lline in replay_log_text.splitlines():
    mt = re.match(r"^\S*T(\d\d):(\d\d):(\d\d\.\d+)", lline)
    if mt:
        sec_of_day = int(mt.group(1)) * 3600 + int(mt.group(2)) * 60 + float(mt.group(3))
        log_entries.append((sec_of_day, lline.strip()))
for gi, (gs, gd) in enumerate(gap_events, 1):
    gmin = gs / 60.0 if gs >= 0 else -1.0
    gepoch = began + max(0.0, gs)
    gutc = time.strftime("%H:%M:%S", time.gmtime(gepoch))
    gsec = (gepoch % 86400.0)
    near_row = min(rows[1:], key=lambda r: abs(r[0] - gmin)) if len(rows) > 1 else rows[0]
    idx_r = rows.index(near_row)
    cpu_pct = 100.0 * (near_row[3] - rows[idx_r - 1][3]) / max(1.0, 60.0 * (near_row[0] - rows[idx_r - 1][0])) if idx_r > 0 else 0.0
    print(f"GAP #{gi:02d}: minute={gmin:6.2f} utc={gutc} dur={gd:.3f}s page={near_row[1]}MB rest={near_row[2]}MB cpu={cpu_pct:.0f}%", flush=True)
    near_logs = [ln for sod, ln in log_entries if min(abs(sod - gsec), 86400.0 - abs(sod - gsec)) <= 3.0]
    for ln in near_logs[:8]:
        print(f"   log: {ln[:220]}", flush=True)
pages = [r[1] for r in rows]; print(f"page memory: first {pages[0]}, highest {max(pages)}, last {pages[-1]} MB")
say("still playing at the end", moving() if mode == "before" else steady()); shot(f"{mode}-end")
if mode == "stay": say("the live picture still moves in the corner", corner())
print("memory settings by program:", app(r"""for p in /proc/[0-9]*; do read -r c < $p/comm 2>/dev/null || continue; case $c in WebKit*|retakeforge) echo "$c: $(tr '\0' ' ' < $p/environ | grep -o 'MALLOC_[^ ]*' | tr '\n' ' ')";; esac; done""").strip().replace("\n", ", "))
if mode in ("stay", "off"):
    before = clips(); no_undo()
    for _ in range(20): key("s", wait=5)
    times = {}
    for at, event, op in re.findall(r"^\S*T(\d\d:\d\d:\d\d\.\d+)\S*.*?event=save_(start|committed)\b.*?save=(\S+)", app("find /rf -xdev -name 'replay.log*' -type f | xargs cat"), re.M):
        h, m, sec = at.split(":"); times.setdefault(op, {}).setdefault(event, int(h) * 3600 + int(m) * 60 + float(sec))
    took = sorted(round(1000 * (t["committed"] - t["start"])) for t in times.values() if len(t) == 2)
    say(f"20 presses of Save made {clips() - before} clips", clips() - before == 20)
    print("ms from the start of a save to the clip on the disk:", took, "middle", took[len(took) // 2] if took else None); say("it still plays", steady()); shot(f"{mode}-saved")
say(f"the corner was as asked at {sum(seen)} of {len(seen)} looks", True if mode == "blind" else all(seen) if mode in ("stay", "before") else not any(seen))

held = re.findall(r'event=page code="?live_emptied"? ms=(\d+)', app("find /rf -xdev -name 'replay.log*' -type f | xargs cat"))
print("the live player held, in ms of video per minute:", [int(h) % 1_000_000 for h in held], "in ranges:", sorted({int(h) // 1_000_000 for h in held}))
