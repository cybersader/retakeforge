"""Press Save twice with different gaps, many times. Then one more press shows whether Save still works.

Runs on the host and counts the receipts in the clip library, so a message on the screen is not enough.
"""
import os, subprocess, sys, time

GAPS = [1.2, 1.0, 0.9, 1.4, 1.1, 1.0, 1.3, 1.8, 0.9, 1.2]
SAVE = (1104, 853)


def tools(*cmd, **kw):
    return subprocess.run(["docker", "exec", "--user", "1000:1000", "-e", "DISPLAY=:99", "rep-tools", *map(str, cmd)], **kw)


def clips():
    out = subprocess.run(["docker", "exec", "rep-app", "bash", "-c",
                          "find /rf/.local/share -path '*dvr-library/ops/*.json' | wc -l"], stdout=subprocess.PIPE, text=True)
    return int(out.stdout)


def shot(name):
    tools("ffmpeg", "-nostdin", "-y", "-v", "error", "-f", "x11grab", "-video_size", "1440x900", "-i", ":99", "-frames:v", "1",
          "-vf", "scale=960:-1", f"/rf/press-{name}.png")


def gone():
    """The app must still run. Its log and memory say what happened if it does not."""
    out = subprocess.run(["docker", "exec", "rep-app", "bash", "-c",
        'for p in /proc/[0-9]*; do read -r c < $p/comm 2>/dev/null; case $c in retakeforge|memcheck*|WebKit*) echo "$c $(grep -E VmRSS $p/status | tr -dc 0-9) $(grep Threads $p/status | tr -dc 0-9) $(ls $p/fd | wc -l)";; esac; done'],
        stdout=subprocess.PIPE, text=True).stdout.split("\n")
    print("   ", " | ".join(x for x in out if x), flush=True)
    return not any(x.startswith(("retakeforge", "memcheck")) for x in out)


rounds = int(sys.argv[1]); time.sleep(25)
none = stuck = locked = double = 0
for n in range(rounds):
    gap, before = GAPS[n % len(GAPS)], clips()
    tools("xdotool", "mousemove", 900, 700, "sleep", 0.9, "mousemove", *SAVE, "sleep", 0.3, "click", 1, "sleep", gap, "click", 1)
    time.sleep(1.2); shot("soon"); time.sleep(4.3)
    middle = clips()
    tools("xdotool", "mousemove", 1100, 850, "sleep", 0.2, "mousemove", *SAVE, "sleep", 0.2, "click", 1)
    time.sleep(4.5); after = clips()
    note = ""
    if middle == before:
        none += 1; note += " NOTHING SAVED BY THE DOUBLE PRESS"
    if middle - before == 2:
        double += 1
    if after == middle:
        stuck += 1; note += " THE NEXT PRESS SAVED NOTHING"; shot(f"stuck-{n:02d}")
        time.sleep(25); late = clips()
        tools("xdotool", "mousemove", 1100, 850, "sleep", 0.3, "mousemove", *SAVE, "sleep", 0.2, "click", 1); time.sleep(4.5)
        end = clips()
        if end == late:
            locked += 1; shot(f"locked-{n:02d}")
            # Free alpha.12 as a person would, with the link in the corner.
            tools("xdotool", "mousemove", 1335, 47, "sleep", 0.3, "click", 1); time.sleep(6)
        note += f" (25 s later {late - after} more, another press {end - late} more)"
    print(f"{n:2d} gap {gap}: {middle - before} clips, next press {after - middle}{note}", flush=True)
    tools("xdotool", "mousemove", 1435, 895); time.sleep(4)
    if n % 5 == 4 or after == middle:
        if gone():
            print("THE APP IS GONE", flush=True); break
print(f"rounds {rounds}: double press saved nothing {none}, next press saved nothing {stuck}, still locked 30 s later {locked}, "
      f"two clips from two presses {double}, clips in all {clips()}")
shot("end")
