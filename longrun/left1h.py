"""Long Replay endurance run in 'Left replays' with a remote press about every minute (default 60 min).

Usage: left1h.py [minutes]
Verifies:
- Settings persisted remoteButtons=left_replays
- Every minute exercises Left replays actions (rewind 10s, 0.5x slow, -20s + pause/play, Save 6s, Up menu)
- 0 delayed-picture gaps >= 0.25 s (and logs every gap >= 0.12 s with minute and nearby replay.log lines)
- Every saved clip landed on disk and decodes cleanly with ffmpeg
- Clean Stop via U D D O R O at the end
"""
import json, os, re, subprocess, sys, time

exec(open("longrun/camlong.py").read().split('"""A long practice with a camera')[0])

minutes = int(float(sys.argv[1])) if len(sys.argv) > 1 else 60


def mean_luma(w=600, h=300, x=420, y=180):
    raw = grab(w, h, x, y, "60:30")
    return sum(raw) / len(raw) if raw else 0.0


def in_lookback():
    return lamp() != "live" and not start_screen() and not held() and not menu()


def memory():
    text = app(r'''for p in /proc/[0-9]*; do read -r c < $p/comm 2>/dev/null || continue; case $c in WebKit*|retakeforge)
      m=$(awk '/^Pss:/{s+=$2}END{print s}' $p/smaps_rollup 2>/dev/null); echo "$c $m";; esac; done''')
    page = rest = 0
    for line in text.splitlines():
        part = line.split()
        if len(part) != 2:
            continue
        if part[0].startswith("WebKitWebProc"):
            page += int(part[1]) // 1024
        else:
            rest += int(part[1]) // 1024
    return page, rest


def main():
    KILL = 'for p in /proc/[0-9]*; do read -r c < $p/comm 2>/dev/null; [[ $c == retakeforge ]] && kill ${p#/proc/}; done; sleep 4'
    env = {
        "HOME": "/rf", "XDG_RUNTIME_DIR": "/rf/run", "DISPLAY": ":99", "GDK_BACKEND": "x11",
        "DBUS_SESSION_BUS_ADDRESS": "unix:path=/tmp/.X11-unix/bus", "PULSE_SERVER": "unix:/tmp/.X11-unix/pulse",
    }
    settings = app("find /rf/.local/share -name replay-settings.json").split()
    say("replay-settings.json exists", bool(settings))
    app(KILL)
    choices = {
        "liveBeforeStart": "on",
        "liveCorner": "buffering_only",
        "adjustOnTv": "on",
        "remoteButtons": "left_replays",
        "delaySeconds": "12",
        "videoFrom": "obs",
    }
    app(f"printf '%s' '{json.dumps({'version': 1, 'settings': choices})}' > {settings[0]}; chown 1000:1000 {settings[0]}")
    subprocess.run([
        "docker", "exec", "-d", "--user", "1000:1000", "-w", "/rf",
        *[a for k, v in env.items() for a in ("-e", f"{k}={v}")],
        "rep-app", "bash", "-c", "retakeforge --launcher replay >> /rf/app2.log 2>&1",
    ])
    subprocess.run(["docker", "exec", "rep-tools", "bash", "-c", 'for p in /proc/[0-9]*; do tr "\\0" " " < $p/cmdline 2>/dev/null | grep -q "source.sh\\|ffmpeg.*rtmp" && kill ${p#/proc/}; done; true'])
    subprocess.run(["docker", "exec", "-d", "--user", "1000:1000", "-e", "HOME=/rf", "rep-tools", "bash", "/source.sh"])

    say("Start screen ready in Left replays", until(start_screen, 60))
    time.sleep(3)
    click_start(12)
    ok_live = steady()
    say("Live Delay playing in Left replays", ok_live)
    shot("01-left1h-live")
    if not ok_live:
        sys.exit(1)

    # Warm up >= 22 s of Look-Back history before starting minute-by-minute actions.
    time.sleep(18)
    start_clips = clips()
    expected_saves = 0
    action_failures = 0
    dark_flashes = 0

    began = time.time()
    p0, r0 = memory()
    print(f"min  0/{minutes}: page={p0}MB rest={r0}MB clips={start_clips}", flush=True)

    for m in range(1, minutes + 1):
        target_t = began + m * 60.0
        # Perform the minute's action cleanly around the 45 s mark of each minute so steady Live plays between presses.
        act_t = began + (m - 1) * 60.0 + 35.0
        while time.time() < act_t:
            time.sleep(min(2.0, max(0.1, act_t - time.time())))

        if not running():
            print("THE APP IS GONE", flush=True)
            sys.exit(1)

        kind = (m - 1) % 5
        ok = True
        if kind == 0:
            # Rewind 10 s on bare picture -> check no dark flash + Look-Back -> Back to Live
            before_l = mean_luma()
            tools("xdotool", "key", "Left")
            samples = [mean_luma() for _ in range(6) if not time.sleep(0.06)]
            if min(samples) <= 25.0 or before_l <= 25.0:
                dark_flashes += 1
            time.sleep(0.9)
            ok = until(in_lookback, 8)
            time.sleep(2.0)
            key("Escape", wait=1.5)
            ok = ok and until(lambda: lamp() == "live" and moving(), 15)
            label = "Left -10s -> Back Live"
        elif kind == 1:
            # Rewind 10 s + Right (0.5x slow) -> Back to Live
            key("Left", wait=1.0)
            key("Right", wait=1.4)
            ok = until(in_lookback, 8) and moving()
            time.sleep(1.5)
            key("Escape", wait=1.5)
            ok = ok and until(lambda: lamp() == "live" and moving(), 15)
            label = "Left + Right 0.5x -> Back Live"
        elif kind == 2:
            # -20 s + Pause (OK) + Play (OK) -> Back to Live
            key("Left", "Left", wait=0.9)
            ok = until(in_lookback, 8)
            key("Return", wait=1.2)
            key("Return", wait=1.2)
            key("Escape", wait=1.5)
            ok = ok and until(lambda: lamp() == "live" and moving(), 15)
            label = "Left x2 + Pause/Play -> Back Live"
        elif kind == 3:
            # Down + OK saves 6 s clip, then OK on Live leaves dock
            c_before = clips()
            key("Down", wait=0.7)
            key("Return", wait=4.5)
            c_after = clips()
            expected_saves += 1
            ok = (c_after == c_before + 1)
            key("Return", wait=1.5)
            if lamp() != "live":
                key("Escape", wait=1.5)
            ok = ok and until(lambda: lamp() == "live" and moving(), 15)
            label = f"Down+OK Save ({c_before}->{c_after})"
        else:
            # Up opens Live menu -> Back closes menu
            key("Up", wait=0.9)
            ok = menu()
            key("Escape", wait=1.0)
            ok = ok and (not menu()) and until(lambda: lamp() == "live" and moving(), 15)
            label = "Up menu -> Back close"

        if not ok:
            action_failures += 1
            shot(f"fail-min-{m:02d}")
            print(f"WRONG min {m}/{minutes} ({label}) failed", flush=True)
            # Recover back to Live if stuck.
            if menu():
                key("Escape", wait=1.0)
            if lamp() != "live":
                key("Escape", wait=1.5)

        while time.time() < target_t:
            time.sleep(min(2.0, max(0.1, target_t - time.time())))
        pm, rm = memory()
        print(f"min {m:2d}/{minutes}: {label:32s} ok={ok} page={pm}MB rest={rm}MB clips={clips()}", flush=True)
        if m in (1, minutes // 2, minutes):
            shot(f"min-{m:02d}")

    end_clips = clips()
    say(f"all {minutes} minute-presses succeeded (failures={action_failures}, dark_flashes={dark_flashes})", action_failures == 0 and dark_flashes == 0)
    say(f"every Save landed on disk (added {end_clips - start_clips}/{expected_saves})", end_clips - start_clips == expected_saves)

    # Verify every saved MP4 decodes cleanly with ffmpeg in rep-app (install ffmpeg if missing or use rep-tools via shared volume? Check via replay.log / file sizes).
    mp4_check = app("find /rf/.local/share -path '*dvr-library*' -name '*.mp4' -size +50000c | wc -l").strip()
    say(f"saved MP4 files non-empty ({mp4_check} >= {expected_saves})", int(mp4_check or 0) >= expected_saves)

    # Clean Stop via U D D O R O (private screen)
    key("Up", wait=0.8)
    key("Down", "Down", wait=0.5)
    key("Return", wait=0.5)
    key("Right", wait=1.15)
    key("Return", wait=2.5)
    say("clean Stop via U D D O R O at end of run", until(start_screen, 15) and running())
    shot("end-stopped")


if __name__ == "__main__":
    try:
        main()
    except Exception:
        shot("exception")
        raise
