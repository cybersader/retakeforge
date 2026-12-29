"""The public alpha.17 AppImage saves a clip and updates itself to the public alpha.18 in its own window, pressed as a person would."""
import csv, hashlib, io, os, subprocess, sys, time
N = 0; OLD, NEW = "0.1.0-alpha.17", "0.1.0-alpha.18"; FILE = "/rf/apps/RetakeForge.AppImage"
def tools(*c, **k): return subprocess.run(["docker", "exec", "--user", "1000:1000", "-e", "DISPLAY=:99", "rep-tools", *map(str, c)], **k)
def app(cmd, user="0:0"): return subprocess.run(["docker", "exec", "--user", user, "rep-app", "bash", "-c", cmd], stdout=subprocess.PIPE, text=True).stdout.strip()
def picture(name=None):
    global N
    raw = tools("ffmpeg", "-nostdin", "-v", "error", "-f", "x11grab", "-draw_mouse", "0", "-video_size", "1440x900", "-i", ":99", "-frames:v", "1", "-c:v", "png", "-f", "image2pipe", "-", stdout=subprocess.PIPE).stdout
    if name: N += 1; open(f"out/{N:02d}-{name}.png", "wb").write(raw)
    return raw
def words(raw):
    out = []
    for negate in ([], ["-negate"]):
        big = subprocess.run(["convert", "-", "-colorspace", "Gray", "-resize", "200%", *negate, "png:-"], input=raw, stdout=subprocess.PIPE).stdout
        t = subprocess.run(["tesseract", "-", "-", "--psm", "11", "tsv"], input=big, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL).stdout.decode("utf8", "replace")
        out += [(r["text"].strip(), int(r["left"]) / 2, int(r["top"]) / 2, int(r["width"]) / 2, int(r["height"]) / 2) for r in csv.DictReader(io.StringIO(t), delimiter="\t", quoting=csv.QUOTE_NONE) if (r["text"] or "").strip()] + [("|", 0, 0, 0, 0)]
    return out
def text(w): return " ".join(x[0] for x in w)
def find(w, phrase):
    p = phrase.lower().split()
    for i in range(len(w) - len(p) + 1):
        if all(a in x[0].lower() for a, x in zip(p, w[i:i + len(p)])):
            a, b = w[i], w[i + len(p) - 1]; return (a[1] + b[1] + b[3]) / 2, (a[2] + b[2] + b[4]) / 2
def wait(phrases, limit, name):
    end = time.time() + limit; w = []
    while time.time() < end:
        raw = picture(); w = words(raw)
        for p in phrases:
            if find(w, p): picture(name); print(f"ok    the screen says {p!r}", flush=True); return p, w
        time.sleep(1)
    picture("missing-" + name); print(f"WRONG never saw {phrases}: {text(w)[:900]}", flush=True); sys.exit(1)
def click(phrase, limit=20, name="click"):
    _, w = wait([phrase], limit, name); X, Y = find(w, phrase); tools("xdotool", "mousemove", round(X), round(Y), "sleep", .2, "click", 1); time.sleep(1.2)
def orange(raw):
    """The middle of the one orange button. Its top edge is one long orange line above the letters."""
    rgb = subprocess.run(["convert", "-", "-depth", "8", "rgb:-"], input=raw, stdout=subprocess.PIPE).stdout
    for y in range(100, 860):
        run = 0
        for x in range(300, 1140):
            r, g, b = rgb[(y * 1440 + x) * 3:(y * 1440 + x) * 3 + 3]; run = run + 1 if r > 200 and 70 < g < 170 and b < 90 else 0
            if run >= 60: return x - 20, y + 10
def press(heading, limit, name):
    """Wait until the window says this, then press its orange button."""
    end = time.time() + limit
    while time.time() < end:
        raw = picture(); w = words(raw); at = orange(raw)
        if find(w, heading) and at:
            picture(name); print(f"ok    {heading!r}: pressed the orange button at {at}", flush=True); tools("xdotool", "mousemove", *at, "sleep", .2, "click", 1); time.sleep(1.5); return
        time.sleep(1)
    picture("missing-" + name); print(f"WRONG {heading!r} with a button never came: {text(w)[:900]}", flush=True); sys.exit(1)
def stop_app(): app('for p in /proc/[0-9]*; do read -r c < $p/comm 2>/dev/null; [[ $c == retakeforge* || $c == AppRun* ]] && kill ${p#/proc/}; done; sleep 5')
def start_app():
    env = {"HOME": "/rf", "XDG_RUNTIME_DIR": "/rf/run", "DISPLAY": ":99", "GDK_BACKEND": "x11", "DBUS_SESSION_BUS_ADDRESS": "unix:path=/tmp/.X11-unix/bus", "PULSE_SERVER": "unix:/tmp/.X11-unix/pulse", "APPIMAGE_EXTRACT_AND_RUN": "1"}
    subprocess.run(["docker", "exec", "-d", "--user", "1000:1000", "-w", "/rf", *[a for k, v in env.items() for a in ("-e", f"{k}={v}")], "rep-app", "bash", "-c", f"{FILE} --launcher replay >> /rf/app2.log 2>&1"]); time.sleep(12)
def sender(on):
    if on: subprocess.run(["docker", "exec", "-d", "--user", "1000:1000", "-e", "HOME=/rf", "rep-tools", "bash", "/source.sh"]); time.sleep(3)
    else: subprocess.run(["docker", "exec", "rep-tools", "bash", "-c", "for p in /proc/[0-9]*; do a=$(tr '\\0' ' ' < $p/cmdline 2>/dev/null); [[ $a == *rtmp://* || $a == *source.sh* ]] && [[ ${p#/proc/} != $$ ]] && kill -9 ${p#/proc/}; done; true"])
def clips(): return int(app("find /rf/.local/share -path '*dvr-library/ops/*.json' | wc -l"))
def dots(): tools("xdotool", "mousemove", 1394, 46, "click", 1); time.sleep(1.2)

stop_app(); app(f"mkdir -p /rf/apps && cp /tmp/RetakeForge_{OLD}_amd64.AppImage {FILE} && chown -R 1000:1000 /rf/apps; command -v update-ca-certificates || (apt-get update -qq; apt-get install -y -qq ca-certificates) >/dev/null 2>&1")
print("before:", app(f"sha256sum {FILE}")); start_app(); sender(True)
wait(["screen shows the camera"], 40, "old-start"); tools("xdotool", "key", "Return"); time.sleep(35); picture("old-playing")
tools("xdotool", "mousemove", 900, 700, "sleep", 1, "mousemove", 1104, 853, "sleep", .4, "click", 1); time.sleep(6); picture("old-saved"); before = clips()
for _ in range(4):
    if before: break
    tools("xdotool", "mousemove", 900, 700, "sleep", 1, "mousemove", 1104, 853, "sleep", .4, "click", 1); time.sleep(8); before = clips()
picture("old-saved-end"); assert before; print("clips saved with alpha.17:", before)
stop_app(); sender(False); start_app(); wait(["screen shows the camera"], 40, "old-again")
dots(); click("Updates", name="menu"); time.sleep(2)
click("The newest test versions", name="channel"); time.sleep(2); print("     ", text(words(picture("channel-chosen")))[:700])
press("Look for a new version", 20, "check"); press("is available", 60, "found"); press("ready to install", 240, "downloaded"); wait(["Close and reopen"], 60, "installed")
print("after: ", app(f"sha256sum {FILE}; ls -la /rf/apps")); 
stop_app(); start_app(); wait(["Same as before"], 60, "new-start"); print("clips after the update:", clips(), "ok" if clips() == before else "WRONG")
dots(); click("Updates", name="new-menu"); time.sleep(3); t = text(words(picture("new-updates"))); print("ok    the window names alpha.18" if NEW in t or "alpha.18" in t else "WRONG no alpha.18", t[:600])
tools("xdotool", "key", "Escape"); time.sleep(1); sender(True); wait(["Same as before"], 20, "new-ready"); tools("xdotool", "mousemove", 131, 843, "click", 1); time.sleep(12); picture("new-held"); tools("xdotool", "mousemove", 131, 843, "click", 1, "mousemove", 1439, 899); time.sleep(12); wait(["Live Delay"], 30, "new-playing")
print("published:", hashlib.sha256(open(f"files/RetakeForge_{NEW}_amd64.AppImage", "rb").read()).hexdigest()); print("RESULT done")
