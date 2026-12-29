"""A whole practice with only the keys of a TV remote, in the installed app. One picture after every step."""
import subprocess, time
n = 0
def tools(*c, **k): return subprocess.run(["docker", "exec", "--user", "1000:1000", "-e", "DISPLAY=:99", "rep-tools", *map(str, c)], **k)
def app(cmd): return subprocess.run(["docker", "exec", "rep-app", "bash", "-c", cmd], stdout=subprocess.PIPE, text=True).stdout
def shot(name):
    global n; n += 1
    tools("ffmpeg", "-nostdin", "-y", "-v", "error", "-f", "x11grab", "-draw_mouse", "0", "-video_size", "1440x900", "-i", ":99", "-frames:v", "1",
          "-vf", "scale=960:-1", f"/rf/r-{n:02d}-{name}.png")
LAST = 0
def key(*keys, wait=0.7):
    global LAST
    for k in keys:
        if k in ("Return", "Escape", "BackSpace"): LAST = time.time()
        tools("xdotool", "key", k); time.sleep(wait)
def no_undo():
    """Back takes the last press back for ten seconds. After that it opens the menu."""
    time.sleep(max(0, 10.8 - (time.time() - LAST)))
def grab(w, h, x, y, out):
    return tools("ffmpeg", "-nostdin", "-v", "error", "-f", "x11grab", "-draw_mouse", "0", "-video_size", f"{w}x{h}", "-i", f":99+{x},{y}", "-frames:v", "1",
                 "-vf", f"scale={out}:flags=area", "-f", "rawvideo", "-pix_fmt", "rgb24", "-", stdout=subprocess.PIPE).stdout
def moving():
    """The number of the picture in the corner of the test video changes with every picture."""
    a = grab(56, 24, 62, 64, "56:24"); time.sleep(.6); b = grab(56, 24, 62, 64, "56:24"); return sum(abs(p-q) for p, q in zip(a, b))/max(1, len(a)) > .3
def lamp():
    r, g, b = tuple(grab(6, 6, 43, 47, "1:1"))[:3]; return "live" if g > 120 and r < 110 else "other"
def clips(): return int(app("find /rf/.local/share -path '*dvr-library/ops/*.json' | wc -l"))
def running(): return "yes" in app('for p in /proc/[0-9]*; do read -r c < $p/comm 2>/dev/null; [[ $c == retakeforge ]] && echo yes; done')
def say(what, ok): print("ok   " if ok else "WRONG", what, flush=True)
def until(test, limit):
    end = time.time() + limit
    while time.time() < end:
        if test(): return True
        time.sleep(1)
    return False
def fresh():
    app('for p in /proc/[0-9]*; do read -r c < $p/comm 2>/dev/null; [[ $c == retakeforge ]] && kill ${p#/proc/}; done; sleep 4')
    env = {"HOME": "/rf", "XDG_RUNTIME_DIR": "/rf/run", "DISPLAY": ":99", "GDK_BACKEND": "x11", "DBUS_SESSION_BUS_ADDRESS": "unix:path=/tmp/.X11-unix/bus", "PULSE_SERVER": "unix:/tmp/.X11-unix/pulse"}
    subprocess.run(["docker", "exec", "-d", "--user", "1000:1000", "-w", "/rf", *[a for k, v in env.items() for a in ("-e", f"{k}={v}")], "rep-app", "bash", "-c", "retakeforge --launcher replay >> /rf/app2.log 2>&1"])
    time.sleep(9); subprocess.run(["docker", "exec", "-d", "--user", "1000:1000", "-e", "HOME=/rf", "rep-tools", "bash", "/source.sh"]); time.sleep(2)
tools("xdotool", "mousemove", 1439, 899); fresh(); shot("start")

def px(X, Y): return tuple(grab(4, 4, X, Y, "1:1"))[:3]
def white(X, Y): return min(px(X, Y) or (0,)) > 235
def start_screen(): return white(60, 824) and not white(400, 824)
def held(): return white(60, 824) and white(400, 824)
def click_start(wait=12):
    """Holds this moment, and plays from it after `wait` seconds. The buttons stand in the row at the bottom."""
    for what, there in (("Start the delay", start_screen), ("Play from here", held)):
        if not until(there, 20): print(f"WRONG no button {what}", flush=True); shot("no-button"); return
        time.sleep(1.2 if there is start_screen else wait)
        tools("xdotool", "mousemove", 100, 846, "click", 1, "mousemove", 1439, 899)
        globals()["LAST"] = time.time()
def menu(): return any(white(1100, y) for y in (252, 302, 367, 410, 490, 520))
def steady():
    """Live Delay has played for four seconds without a cover over it."""
    def once(): return lamp() == "live" and moving()
    def held():
        for _ in range(4):
            if not once(): return False
        return True
    return until(held, 90)
def open_menu():
    no_undo()
    for _ in range(3):
        key("Escape", wait=1.3)
        if menu(): return True
    return False
key("Return"); time.sleep(3); shot("held"); key("Escape"); time.sleep(1.5); say("Back takes Start back", start_screen()); shot("back-while-held"); key("Return"); time.sleep(11); key("Return")
say("OK on the start screen starts Live Delay", steady()); shot("live")
say("Back opens the menu", open_menu()); shot("menu"); one = grab(56, 24, 62, 64, "56:24"); time.sleep(1.5); two = grab(56, 24, 62, 64, "56:24")  # the frame counter of the test video
say("the video plays on behind it", sum(abs(p - q) for p, q in zip(one, two)) / len(one) > .3)
key("Escape", wait=1); seen = (not menu(), lamp(), moving()); shot("menu-closed"); say(f"Back closes the menu, Live Delay goes on {seen}", seen == (True, "live", True))
say("Backspace opens it too", (key("BackSpace", wait=1.3), menu())[1]); key("Return", wait=1.2); say("Keep watching goes on", not menu() and lamp() == "live")
for i in range(3):
    before = clips(); key("Up", "Left"); time.sleep(2)
    if i == 0: shot("look-back"); say("Look-Back opens with the arrows", lamp() != "live")
    key("Down"); key("Return"); time.sleep(5)
    if i == 0: shot("saved")
    say(f"OK on Save keeps one clip ({clips()} on the disk)", clips() == before + 1)
    key("Escape"); time.sleep(2.5); say("Back returns to Live first, without a menu", lamp() == "live" and not menu()); steady()
say("Back opens the menu", open_menu()); key("Down", wait=1); shot("menu-saved-clips"); key("Return", wait=4); shot("clips"); say("Saved clips open", lamp() != "live" and not menu())
key("Right", wait=1); shot("clips-right"); key("Return", wait=3); shot("full-screen"); say("the clip fills the screen and plays", moving())
key("Return", wait=1.5); shot("paused"); say("OK pauses", not moving()); key("Return", wait=1.5); say("OK plays again", moving())
key("Down", wait=1); shot("controls"); key("Right", "Right"); key("Return", wait=1)
one = grab(116, 44, 0, 45, "58:22"); time.sleep(2.5); two = grab(116, 44, 0, 45, "58:22")  # The number of the picture.
shot("slow")
say("slow motion plays", sum(abs(p - q) for p, q in zip(one, two)) / len(one) > .3); key("Up")
key("Left", wait=2.5); shot("newer"); key("Left", wait=1.2); shot("newest-says-so"); key("Escape", wait=2); shot("clips-again"); key("Escape", wait=3); shot("camera")
say("Back from the clips goes to the camera", steady()); shot("camera-live")
say("Back opens the menu", open_menu()); key("Down", "Down", wait=.8); shot("menu-stop"); key("Return", wait=3); shot("stopped"); say("Stop leads to the start screen", start_screen() and running())
key("Return", wait=20); shot("held-20"); key("Return", wait=2); say("starting again with a longer delay works", until(lambda: lamp() == "live" and moving(), 60)); steady(); shot("live-20")
no_undo(); key("Escape", "Escape", "Escape", "Escape", "Escape", wait=.12); time.sleep(2); shot("five-backs"); say("five quick presses do not end practice", moving() and running())
