"""Install on a fresh system, then the first double press of Save ever, 1.2 s apart. Which parts were saved?"""
import re, subprocess, sys, time, os
def tools(*c, **k): return subprocess.run(["docker", "exec", "--user", "1000:1000", "-e", "DISPLAY=:99", "rep-tools", *map(str, c)], **k)
def app(cmd): return subprocess.run(["docker", "exec", "rep-app", "bash", "-c", cmd], stdout=subprocess.PIPE, text=True).stdout
def ranges():
    t = app("cat $(find /rf/.local/share -path '*dvr-library/takes/*.json') /dev/null 2>/dev/null").replace("}{", "}\n{").split("\n")
    return sorted((int(re.search(r'"requested_start_ms": *"?(\d+)', x)[1]), int(re.search(r'"requested_end_ms": *"?(\d+)', x)[1])) for x in t if "requested_start_ms" in x)
def ops(): return int(app("find /rf/.local/share -path '*dvr-library/ops/*.json' | wc -l"))
env = dict(os.environ, RFID="rep", KEEP="1", PLAYBACK_CONTAINER_ARGS="--cap-add SYS_ADMIN --security-opt apparmor=unconfined")
rpm = [f"files/{f}" for f in os.listdir("files") if f.endswith(".rpm")][0]
odd = done = 0; end = time.time() + 60 * int(sys.argv[1]); n = 0
while time.time() < end:
    n += 1
    subprocess.run("docker rm -f rep-app rep-tools; docker volume rm rep", shell=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    if subprocess.run(["longrun/pair.sh", rpm, "fedora", "out/pair"], env=env, stdout=subprocess.DEVNULL).returncode: print(n, "did not start", flush=True); continue
    time.sleep(25); film = n % 2 == 0; rec = None
    if film: rec = subprocess.Popen(["docker", "exec", "--user", "1000:1000", "-e", "DISPLAY=:99", "rep-tools", "ffmpeg", "-nostdin", "-y", "-v", "error", "-f", "x11grab", "-framerate", "10", "-video_size", "1440x900", "-i", ":99", "-t", "9", "-vf", "scale=960:-1", "-c:v", "libx264", "-preset", "ultrafast", "/rf/r-film.mp4"]); time.sleep(1)
    tools("xdotool", "mousemove", 900, 700, "sleep", .9, "mousemove", 1104, 853, "sleep", .3, "click", 1, "sleep", 1.2, "click", 1)
    if not film: tools("ffmpeg", "-nostdin", "-y", "-v", "error", "-f", "x11grab", "-video_size", "1440x900", "-i", ":99", "-frames:v", "1", "-vf", "scale=960:-1", "/rf/r-soon.png")
    time.sleep(6); got = ops(); done += 1
    if rec: rec.wait()
    print(n, "film" if film else "still", "clips", got, ranges(), "" if got == 2 else "  <<<<", flush=True)
    if got != 2:
        odd += 1; subprocess.run(["docker", "cp", f"rep-tools:/rf/r-{'film.mp4' if film else 'soon.png'}", f"out/odd-{n}{'.mp4' if film else '.png'}"])
        subprocess.run(f"docker cp rep-app:/rf/.local/share out/odd-{n}-share", shell=True, stdout=subprocess.DEVNULL)
    elif film and n == 2: subprocess.run(["docker", "cp", "rep-tools:/rf/r-film.mp4", "out/good.mp4"])
print(f"RESULT first double press on a fresh system: not two clips {odd} of {done}")
