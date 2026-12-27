"""Which folders do both launchers use? Then the picture settings of the Creator app must survive a second start."""
import subprocess, time
def app(cmd): return subprocess.run(["docker", "exec", "rep-app", "bash", "-c", cmd], stdout=subprocess.PIPE, text=True).stdout
def tools(*c): return subprocess.run(["docker", "exec", "--user", "1000:1000", "-e", "DISPLAY=:99", "rep-tools", *map(str, c)])
KILL = 'for p in /proc/[0-9]*; do read -r c < $p/comm 2>/dev/null; [[ $c == retakeforge ]] && kill ${p#/proc/}; done; sleep 4; '
def start(args, home, log):
    env = {"HOME": home, "XDG_RUNTIME_DIR": "/rf/run", "DISPLAY": ":99", "GDK_BACKEND": "x11", "DBUS_SESSION_BUS_ADDRESS": "unix:path=/tmp/.X11-unix/bus", "PULSE_SERVER": "unix:/tmp/.X11-unix/pulse"}
    app(KILL + f"mkdir -p {home}; chown 1000:1000 {home}")
    subprocess.run(["docker", "exec", "-d", "--user", "1000:1000", "-w", home, *[a for k, v in env.items() for a in ("-e", f"{k}={v}")], "rep-app", "bash", "-c", f"retakeforge {args} > {log} 2>&1"])
    time.sleep(12)
def shot(name): tools("ffmpeg", "-nostdin", "-y", "-v", "error", "-f", "x11grab", "-draw_mouse", "0", "-video_size", "1440x900", "-i", ":99", "-frames:v", "1", f"/rf/r-{name}.png")
for name, args in (("creator", ""), ("replay", "--launcher replay")):
    start(args, f"/tmp/home-{name}", f"/tmp/{name}.log"); shot(name)
    print(f"--- {name}"); print(app(f"cd /tmp/home-{name}; find . -maxdepth 5 -type d -path './.*' | grep -vE 'mesa|gstreamer|fontconfig|dconf|CacheStorage/|WebKitCache' | sort"), flush=True)
start("", "/tmp/home-creator", "/tmp/creator2.log"); shot("creator-second-start")
print("--- storage files"); print(app("cd /tmp/home-creator; find . -name '*localstorage*' -o -name '*.sqlite3' | sort"))
