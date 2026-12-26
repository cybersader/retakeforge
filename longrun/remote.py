"""A whole practice with only the keys of a TV remote, in the installed app. One picture after every step."""
import subprocess, time
n = 0
def tools(*c, **k): return subprocess.run(["docker", "exec", "--user", "1000:1000", "-e", "DISPLAY=:99", "rep-tools", *map(str, c)], **k)
def app(cmd): return subprocess.run(["docker", "exec", "rep-app", "bash", "-c", cmd], stdout=subprocess.PIPE, text=True).stdout
def shot(name):
    global n; n += 1
    tools("ffmpeg", "-nostdin", "-y", "-v", "error", "-f", "x11grab", "-draw_mouse", "0", "-video_size", "1440x900", "-i", ":99", "-frames:v", "1",
          "-vf", "scale=960:-1", f"/rf/r-{n:02d}-{name}.png")
def key(*keys, wait=0.7):
    for k in keys: tools("xdotool", "key", k); time.sleep(wait)
def grab(w, h, x, y, out):
    return tools("ffmpeg", "-nostdin", "-v", "error", "-f", "x11grab", "-draw_mouse", "0", "-video_size", f"{w}x{h}", "-i", f":99+{x},{y}", "-frames:v", "1",
                 "-vf", f"scale={out}:flags=area", "-f", "rawvideo", "-pix_fmt", "rgb24", "-", stdout=subprocess.PIPE).stdout
def moving(): a = grab(500, 200, 470, 100, "50:20"); time.sleep(.6); b = grab(500, 200, 470, 100, "50:20"); return sum(abs(p-q) for p, q in zip(a, b))/max(1, len(a)) > .3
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
key("Return"); time.sleep(3); shot("filling"); key("Escape"); time.sleep(1); shot("back-while-filling")
say("OK on the start screen starts Live Delay", until(lambda: lamp() == "live" and moving(), 60)); shot("live")
key("Escape"); shot("menu"); say("the video plays on behind the menu", moving()); key("Escape"); time.sleep(.6); shot("menu-closed"); say("Back closes the menu, Live Delay goes on", lamp() == "live" and moving())
key("BackSpace"); shot("menu-backspace"); key("Return"); time.sleep(.8); say("Keep watching goes on", lamp() == "live" and moving())
key("Up", "Left"); time.sleep(2); shot("look-back"); say("Look-Back opens with the arrows", lamp() != "live")
before = clips(); key("Down"); key("Return"); time.sleep(5); shot("saved"); say("OK on Save keeps one clip", clips() == before + 1)
key("Escape"); time.sleep(2.5); shot("back-from-look-back"); say("Back returns to Live first", lamp() == "live")
key("Escape"); time.sleep(.6); shot("after-second-back")
for _ in range(2):
    if lamp() == "live" and moving(): key("s"); time.sleep(5)
say("clips on the disk: %d" % clips(), clips() >= before + 1)
key("Escape", wait=1.2); shot("menu-again"); key("Down", wait=.6); shot("menu-saved-clips"); key("Return", wait=3); shot("clips")
key("Right"); shot("clips-right"); key("Return", wait=2.5); shot("full-screen"); say("the clip fills the screen and plays", moving())
key("Return", wait=1.2); shot("paused"); say("OK pauses", not moving()); key("Return", wait=1.2)
key("Down"); shot("controls"); key("Right", "Right"); shot("speed-chosen"); key("Return", wait=1.5); shot("slow"); key("Up")
key("Left", wait=2); shot("newer"); key("Escape", wait=1.5); shot("clips-again"); key("Escape", wait=4); shot("camera")
say("Back from the clips goes to the camera", until(lambda: lamp() == "live" and moving(), 60)); shot("camera-live")
key("Escape", wait=1.2); key("Down", "Down"); shot("menu-stop"); key("Return", wait=3); shot("stopped"); say("the app still runs", running())
key("Right", wait=.8); shot("45-chosen"); key("Return", wait=4); shot("filling-45"); say("starting again with 45 seconds works", until(lambda: lamp() == "live" and moving(), 110)); shot("live-45")
key("Escape", "Escape", "Escape", "Escape", "Escape", wait=.12); time.sleep(1.5); shot("five-backs"); say("five quick presses do not end practice", moving() and running())
