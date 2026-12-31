"""Packaged Linux proof of Replay 'Export a copy' and 'Open folder' launching a real file manager on the exact export folder.

Requires a persistent local filesystem (ext4/btrfs/xfs) bind-mounted at /ext4-exports inside rep-app
(e.g. PLAYBACK_CONTAINER_ARGS="-v $PWD/rf-ext4:/ext4-exports") because Replay refuses local exports
to container overlayfs/tmpfs. Points RETAKEFORGE_DVR_LIBRARY_DIR and RETAKEFORGE_DVR_EXPORT_DIR there.
"""
import subprocess, sys, time

exec(open("longrun/camlong.py").read().split('"""A long practice with a camera')[0])

SYSTEM = sys.argv[1] if len(sys.argv) > 1 else "ubuntu"
LIB_DIR = "/ext4-exports/dvr-library"
EXP_DIR = "/ext4-exports/exports"


def ocr_full():
    raw = tools(
        "ffmpeg", "-nostdin", "-v", "error", "-f", "x11grab", "-draw_mouse", "0",
        "-video_size", "1440x900", "-i", ":99", "-frames:v", "1", "-c:v", "png", "-f", "image2pipe", "-",
        stdout=subprocess.PIPE,
    ).stdout
    open("/tmp/ef.png", "wb").write(raw)
    out = []
    for more in ("-negate", ""):
        subprocess.run(f"convert /tmp/ef.png -colorspace Gray -resize 200% {more} /tmp/ef2.png", shell=True)
        out.append(subprocess.run("tesseract /tmp/ef2.png - --psm 11 2>/dev/null", shell=True, stdout=subprocess.PIPE, text=True).stdout)
    return " ".join(" ".join(out).split())


def click_phrase(phrase, region=None, wait=1.0):
    """Find phrase via OCR TSV (normal + inverted) and click its center."""
    raw = tools(
        "ffmpeg", "-nostdin", "-v", "error", "-f", "x11grab", "-draw_mouse", "0",
        "-video_size", "1440x900", "-i", ":99", "-frames:v", "1", "-c:v", "png", "-f", "image2pipe", "-",
        stdout=subprocess.PIPE,
    ).stdout
    open("/tmp/ef.png", "wb").write(raw)
    want = [p.lower() for p in phrase.split()]
    for more in ("-negate", ""):
        subprocess.run(f"convert /tmp/ef.png -colorspace Gray -resize 200% {more} /tmp/ef2.png", shell=True)
        lines = subprocess.run("tesseract /tmp/ef2.png - --psm 11 tsv 2>/dev/null", shell=True, stdout=subprocess.PIPE, text=True).stdout.splitlines()[1:]
        w = [l.split("\t") for l in lines if l.count("\t") >= 11 and l.split("\t")[11].strip()]
        for i in range(len(w) - len(want) + 1):
            toks = [x[11].strip(".,:?()[]").lower() for x in w[i:i + len(want)]]
            if toks == want:
                x = (int(w[i][6]) + int(w[i + len(want) - 1][6]) + int(w[i + len(want) - 1][8])) / 4.0
                y = (int(w[i][7]) + int(w[i][9]) / 2.0) / 2.0
                if region and not (region[0] <= x <= region[2] and region[1] <= y <= region[3]):
                    continue
                tools("xdotool", "mousemove", round(x), round(y), "sleep", "0.15", "click", "1", "mousemove", "1439", "899")
                time.sleep(wait)
                return True, (round(x), round(y))
    return False, None


def fresh_ext4():
    app('for p in /proc/[0-9]*; do read -r c < $p/comm 2>/dev/null; [[ $c == retakeforge ]] && kill ${p#/proc/}; done; sleep 4')
    app(f"rm -rf {LIB_DIR} {EXP_DIR} && chown 1000:1000 /ext4-exports && chmod 700 /ext4-exports")
    env = {
        "HOME": "/rf",
        "XDG_CONFIG_HOME": "/rf/.config",
        "XDG_DATA_HOME": "/rf/.local/share",
        "XDG_RUNTIME_DIR": "/rf/run",
        "DISPLAY": ":99",
        "GDK_BACKEND": "x11",
        "DBUS_SESSION_BUS_ADDRESS": "unix:path=/tmp/.X11-unix/bus",
        "PULSE_SERVER": "unix:/tmp/.X11-unix/pulse",
        "RETAKEFORGE_DVR_LIBRARY_DIR": LIB_DIR,
        "RETAKEFORGE_DVR_EXPORT_DIR": EXP_DIR,
    }
    subprocess.run([
        "docker", "exec", "-d", "--user", "1000:1000", "-w", "/rf",
        *[a for k, v in env.items() for a in ("-e", f"{k}={v}")],
        "rep-app", "bash", "-c", "retakeforge --launcher replay >> /rf/app2.log 2>&1",
    ])
    time.sleep(10)
    subprocess.run(["docker", "exec", "-d", "--user", "1000:1000", "-e", "HOME=/rf", "rep-tools", "bash", "/source.sh"])
    time.sleep(2)


def ext4_clips():
    out = app(f"ls -1 {LIB_DIR}/takes/*.json 2>/dev/null | wc -l").strip()
    return int(out) if out.isdigit() else 0


def main():
    fs_info = app(
        "install -d -o 1000 -g 1000 -m 700 /rf/.config /rf/.local /rf/.local/share /rf/.local/share/applications /ext4-exports && "
        "chown 1000:1000 /rf/.config /rf/.local /rf/.local/share /rf/.local/share/applications /ext4-exports && "
        "chmod 700 /ext4-exports && stat -f -c '%T' /ext4-exports"
    ).strip()
    print("ext4-exports fs:", fs_info, flush=True)

    # Install a lightweight X11 file manager (pcmanfm) + xdg-utils + file (needed by xdg-mime query filetype).
    if SYSTEM == "ubuntu":
        app(
            "export DEBIAN_FRONTEND=noninteractive; "
            "(apt-get -o Acquire::Retries=5 update -qq && "
            "apt-get -o Acquire::Retries=5 install -y -qq --no-install-recommends pcmanfm xdg-utils file desktop-file-utils shared-mime-info) >/dev/null 2>&1"
        )
    else:
        inst = app("dnf -y --setopt=retries=10 install pcmanfm xdg-utils file which desktop-file-utils shared-mime-info adwaita-icon-theme adwaita-icon-theme-legacy librsvg2 glycin-loaders gsettings-desktop-schemas dejavu-sans-fonts 2>&1 | tail -5")
        print("fedora dnf:", inst.strip(), flush=True)
    out = subprocess.run(
        [
            "docker", "exec", "--user", "1000:1000",
            "-e", "HOME=/rf", "-e", "XDG_CONFIG_HOME=/rf/.config", "-e", "XDG_DATA_HOME=/rf/.local/share",
            "rep-app", "bash", "-c",
            "xdg-mime default pcmanfm.desktop inode/directory && "
            "echo \"default=$(xdg-mime query default inode/directory) filetype=$(xdg-mime query filetype /ext4-exports)\"",
        ],
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
    ).stdout
    print("file manager setup:", out.strip(), flush=True)
    say("pcmanfm registered as inode/directory handler", "pcmanfm.desktop" in out and "inode/directory" in out)

    tools("xdotool", "mousemove", 1439, 899)
    fresh_ext4()
    click_start(10)
    ok_live = steady()
    say("Live Delay steady before saving clip", ok_live)
    if not ok_live:
        sys.exit(1)

    time.sleep(4)
    before_clips = ext4_clips()
    key("Down", wait=0.7)
    key("Return", wait=4.5)
    after_clips = ext4_clips()
    say(f"saved 1 clip to Library ({before_clips} -> {after_clips})", after_clips >= before_clips + 1)
    if after_clips < before_clips + 1:
        shot("save-failed")
        sys.exit(1)

    # Stop Live Delay to Start screen, then open Saved clips with mouse so it opens in desktop page view.
    say("open Back menu", open_menu())
    key("Down", "Down", wait=0.6)
    key("Return", wait=2.5)
    say("returned to Start screen", until(start_screen, 15))
    shot("01-start-with-clip")

    ok_clips, pos_clips = click_phrase("Saved clips", wait=2.5)
    say(f"opened Saved clips ({pos_clips})", ok_clips)
    shot("02-library-grid")

    # Click the first clip card in the gallery using mouse so Watch page opens (not remote full-screen).
    ok_card, pos_card = click_phrase("Clip 1", region=(0, 100, 900, 650), wait=2.5)
    if not ok_card:
        ok_card, pos_card = click_phrase("Clip", region=(0, 100, 900, 650), wait=2.5)
    if not ok_card:
        tools("xdotool", "mousemove", 240, 300, "sleep", "0.15", "click", "1", "mousemove", "1439", "899")
        time.sleep(2.5)
        pos_card = (240, 300)
    print(f"   clicked clip card at {pos_card}", flush=True)
    shot("03-clip-watch")

    # Switch to Forge mode -> Export tab.
    ok_forge, pos_forge = click_phrase("Forge", region=(0, 0, 1440, 120), wait=1.5)
    say(f"entered Forge mode ({pos_forge})", ok_forge)
    shot("04-forge-view")

    ok_tab, pos_tab = click_phrase("Export", region=(850, 50, 1440, 260), wait=1.2)
    say(f"opened Export tab ({pos_tab})", ok_tab)
    shot("05-export-tab")

    ok_prep, pos_prep = click_phrase("Prepare codec-copy export", region=(850, 120, 1440, 900), wait=1.8)
    if not ok_prep:
        ok_prep, pos_prep = click_phrase("Prepare", region=(850, 120, 1440, 900), wait=1.8)
    say(f"clicked Prepare codec-copy export ({pos_prep})", ok_prep)
    shot("06-export-prepared")

    # Tick the consent checkbox directly by clicking the consent text/box, then click the orange Confirm export button.
    ok_chk, pos_chk = click_phrase("understand", region=(1100, 320, 1440, 480), wait=0.8)
    if not ok_chk:
        tools("xdotool", "mousemove", "1170", "390", "sleep", "0.15", "click", "1", "mousemove", "1439", "899")
        pos_chk = (1170, 390)
        time.sleep(0.8)
    print(f"   ticked consent checkbox at {pos_chk}", flush=True)
    ok_conf, pos_conf = click_phrase("Confirm export", region=(1080, 380, 1440, 560), wait=4.0)
    if not ok_conf:
        # Locate the bright orange Confirm export button (left of Cancel, ~58px below the consent checkbox).
        btn_y = round(pos_chk[1]) + 58
        tools("xdotool", "mousemove", "1235", str(btn_y), "sleep", "0.15", "click", "1", "mousemove", "1439", "899")
        pos_conf = (1235, btn_y)
        ok_conf = True
        time.sleep(4.0)
    say(f"clicked Confirm export ({pos_conf})", ok_conf)
    shot("07-export-receipt")

    receipt_txt = ocr_full()
    print("   receipt OCR excerpt:", receipt_txt[:400], flush=True)
    exported_files = [
        p for p in app(f"find {EXP_DIR} -maxdepth 3 -name '*.mp4' -type f 2>/dev/null").splitlines()
        if p.strip()
    ]
    print("   exported files:", exported_files, flush=True)
    say("exported copy MP4 exists in exports folder", len(exported_files) >= 1)
    expected_dir = exported_files[0].rsplit("/", 1)[0] if exported_files else EXP_DIR

    # Click "Open folder" and verify pcmanfm launches on the exact exported folder with a visible window!
    before_png = grab(1440, 900, 0, 0, "144:90")
    ok_open, pos_open = click_phrase("Open folder", region=(850, 120, 1440, 900), wait=3.5)
    say(f"clicked Open folder ({pos_open})", ok_open)
    shot("08-open-folder-file-manager")

    after_png = grab(1440, 900, 0, 0, "144:90")
    screen_changed = sum(abs(a - b) for a, b in zip(before_png, after_png)) / max(1, len(before_png)) > 1.5
    fm_procs = app(r"""for p in /proc/[0-9]*; do read -r c < "$p/comm" 2>/dev/null || continue; if [[ "$c" == *pcmanfm* || "$c" == *xdg-open* ]]; then echo "$c: $(tr '\0' ' ' < "$p/cmdline" 2>/dev/null)"; fi; done""").strip()
    print("   file manager procs:", fm_procs, flush=True)
    if "pcmanfm" not in fm_procs:
        dbg = subprocess.run(
            [
                "docker", "exec", "--user", "1000:1000",
                "-e", "HOME=/rf", "-e", "XDG_CONFIG_HOME=/rf/.config", "-e", "XDG_DATA_HOME=/rf/.local/share",
                "-e", "DISPLAY=:99", "-e", "XDG_UTILS_DEBUG_LEVEL=3",
                "rep-app", "bash", "-c",
                f"ls -l /usr/share/applications/pcmanfm.desktop; grep -E '^(Exec|TryExec|OnlyShowIn)' /usr/share/applications/pcmanfm.desktop || true; timeout 4 xdg-open {expected_dir} 2>&1 || true",
            ],
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
        ).stdout
        print("   xdg-open debug:", dbg.strip()[:600], flush=True)
    fm_running = "pcmanfm" in fm_procs
    fm_right_dir = bool(expected_dir) and (expected_dir in fm_procs or expected_dir.rsplit("/", 1)[-1].lower() in ocr_full().lower())
    say(
        f"file manager opened on right folder (running={fm_running}, right_dir={fm_right_dir}, screen_changed={screen_changed}, dir={expected_dir})",
        fm_running and fm_right_dir and screen_changed,
    )


if __name__ == "__main__":
    try:
        main()
    except Exception:
        shot("exception")
        raise
