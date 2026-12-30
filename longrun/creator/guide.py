#!/usr/bin/env python3
"""Case guide: Walk docs-site/src/content/docs/getting-started/first-recording.md step by step,
checking that every bold UI button and word named in each step appears on screen at that step.
"""
import os
import re
import sys
import time
import lib

# Bold tokens in first-recording.md that are keyboard keys, external OBS buttons, or prose headers (not on-screen RetakeForge labels).
NON_SCREEN_BOLD = {
    "retakeforge", "enter", "r", "ctrl+shift+t", "shift+r", "ctrl+shift+r", "command", "ctrl",
    "cmd+shift+t", "x", "n", "m", "c", "esc", "g", "ctrl+z", "cmd+z", "ctrl+shift+z", "cmd+shift+z",
    "ctrl+4", "cmd+4", "space", "e", "start streaming", "stop streaming", "stop stream",
    "review first in export-prep:", "quick export from capture:", "choose a project", "new project",
    "undo", "redo",  # Undo/Redo are icon-only buttons in the top bar (tooltips only)
}

# Exact short badges shown in rows when the Take is not opened in the inspector.
BADGE_FALLBACK = {
    "alternative": ("alternative", "alt"),
    "discarded": ("discarded", "disc"),
    "good": ("good",),
    "quick export to mp4…": ("quick export to mp4",),
    "quick export to mp4...": ("quick export to mp4",),
}


def parse_guide_steps(md_path):
    with open(md_path, "r", encoding="utf8") as f:
        text = f.read()
    steps = {}
    cur = None
    for line in text.splitlines():
        m = re.match(r"^##\s+(\d+)\.\s+(.*)$", line.strip())
        if m:
            cur = int(m.group(1))
            steps[cur] = {"title": m.group(2).strip(), "bold": []}
            continue
        if line.startswith("## "):
            cur = None
            continue
        if cur is not None:
            for b in re.findall(r"\*\*([^*]+)\*\*", line):
                b_clean = b.strip()
                if b_clean and b_clean not in steps[cur]["bold"]:
                    steps[cur]["bold"].append(b_clean)
    return steps


def screen_has_phrase(txt_lower, phrase):
    low = phrase.lower().rstrip("….").strip()
    cands = BADGE_FALLBACK.get(phrase.lower(), (low,))
    norm_screen = re.sub(r"[^a-z0-9+]+", " ", txt_lower)
    for c in cands:
        norm_c = re.sub(r"[^a-z0-9+]+", " ", c.lower()).strip()
        if norm_c and norm_c in norm_screen:
            return True
    return False


def check_step_words(step_num, steps, screen_texts, skip_extra=()):
    info = steps.get(step_num)
    if not info:
        return
    combined = " ".join(screen_texts).lower()
    skip = set(NON_SCREEN_BOLD) | {s.lower() for s in skip_extra}
    checked = []
    missing = []
    for phrase in info["bold"]:
        if phrase.lower() in skip:
            continue
        checked.append(phrase)
        if not screen_has_phrase(combined, phrase):
            missing.append(phrase)
    lib.say(
        f"step {step_num} ({info['title']}): all bold UI words on screen ({len(checked) - len(missing)}/{len(checked)}; missing={missing})",
        len(missing) == 0 and len(checked) > 0,
    )


def has_preview_esc_pill(raw):
    """Verify the PREVIEW [ESC] pill at top-left of the preview viewport by position and colour (no tiny-label OCR)."""
    rgb = lib.tools("convert", "-", "-depth", "8", "rgb:-", capture=True, input_bytes=raw).stdout
    if len(rgb) < 1440 * 900 * 3:
        return False, "short-rgb"

    def stats(x0, y0, x1, y1):
        vals = []
        for y in range(y0, y1):
            row = y * 1440 * 3
            for x in range(x0, x1):
                o = row + x * 3
                vals.append((rgb[o] + rgb[o + 1] + rgb[o + 2]) // 3)
        vals.sort()
        return vals[len(vals) // 2], vals[-1], sum(1 for v in vals if v > 130)

    p_med, p_max, p_br = stats(1064, 175, 1122, 189)
    e_med, e_max, e_br = stats(1126, 175, 1155, 189)
    red_px = 0
    for y in range(175, 189):
        row = y * 1440 * 3
        for x in range(1064, 1085):
            o = row + x * 3
            r, g, b = rgb[o], rgb[o + 1], rgb[o + 2]
            if r > 150 and r > g + 60 and r > b + 60:
                red_px += 1
    ok = (
        red_px < 4
        and p_med < 55
        and p_br >= 35
        and 65 <= e_med <= 125
        and (e_med - p_med) >= 30
        and 12 <= e_br <= 120
        and e_max < 210
    )
    return ok, f"red={red_px} prev=({p_med},{p_max},{p_br}) esc=({e_med},{e_max},{e_br})"


def main():
    md_path = sys.argv[1] if len(sys.argv) > 1 else "docs-site/src/content/docs/getting-started/first-recording.md"
    lib.say(f"loaded guide file {md_path}", os.path.isfile(md_path))
    if not os.path.isfile(md_path):
        lib.finish("guide", "missing first-recording.md")

    steps = parse_guide_steps(md_path)
    lib.say(f"parsed numbered steps 1..7 from first-recording.md ({sorted(steps.keys())})", all(k in steps for k in range(1, 8)))

    lib.stop_obs()
    lib.stop_app()
    lib.app_sh("rm -rf /rf/.local/share/com.retakeforge.app /rf/exports/* 2>/dev/null || true")
    lib.start_app()

    # Step 1: Open RetakeForge and Create a Project (Enter on focused Create my first project)
    lib.wait_text(["Welcome to RetakeForge", "Create my first project"], limit=25, name="guide-step1-welcome")
    raw1 = lib.picture("guide-step1-screen")
    txt1 = lib.ocr_text(lib.words(raw1)) + " " + lib.ocr_crop(760, 795, 280, 55, blue=True)
    check_step_words(1, steps, [txt1])
    lib.focus_retakeforge()
    lib.key("Return", wait=1.8)
    opened, _, _ = lib.wait_text(["SEGMENTS"], limit=15, name="guide-step1-opened", region=(0, 50, 1040, 160))
    lib.say("step 1: pressing Enter opened Capture workspace", opened is not None)

    # Step 2: Start Streaming from OBS -> live picture and Start Recording appear
    lib.say("step 2: OBS started streaming", lib.start_obs(width=640, height=360, keyint=1, bitrate_kbps=1800))
    lib.wait_text(["Start Recording"], limit=25, name="guide-step2-ready", region=(1030, 420, 1440, 620))
    raw2 = lib.picture("guide-step2-screen")
    txt2 = lib.ocr_text(lib.words(raw2))
    bright, moving, luma, diff = lib.preview_check()
    lib.say(f"step 2: live picture visible and moving before recording (luma={luma} diff={diff})", bright and moving)
    check_step_words(2, steps, [txt2])

    # Step 3: Click Start Recording -> red REC indicator, timer, Segment 1
    lib.say("step 3: clicked Start Recording and REC started", lib.start_recording("guide-step3"))
    time.sleep(8)
    raw3 = lib.picture("guide-step3-screen")
    txt3 = lib.ocr_text(lib.words(raw3))
    check_step_words(3, steps, [txt3, txt2])

    # Step 4: Retry (R) -> Alternative, Rewind (Shift+R) -> OUT, Discard (X) -> Discarded
    lib.key("r", wait=1.0)
    time.sleep(8)
    raw4a = lib.picture("guide-step4-after-retry")
    txt4a = lib.ocr_text(lib.words(raw4a))
    # Click Take 1 to also see full "Alternative" in the inspector
    icons4 = lib.find_play_icons(raw4a)
    if icons4:
        lib.click_xy(icons4[0][0], icons4[0][1], wait=1.0)
    raw4_alt = lib.picture("guide-step4-alt-inspector")
    txt4_alt = lib.ocr_text(lib.words(raw4_alt))
    lib.key("Escape", wait=0.6)
    # Press Shift+R (Rewind) so an OUT (abandoned) row is actually created, verified via project.json + UI row count
    rows_before_rew = len(lib.find_play_icons(lib.picture()))
    lib.key("shift+r", wait=1.5)
    time.sleep(2.5)
    raw4_rew = lib.picture("guide-step4-after-rewind")
    rows_after_rew = len(lib.find_play_icons(raw4_rew))
    proj4 = lib.read_project()
    ab4 = [t for s in (proj4 or {}).get("segments", []) for t in s.get("takes", []) if t.get("state") == "abandoned"]
    lib.say(
        f"step 4: Rewind created an OUT (abandoned) row (ab={len(ab4)} rows={rows_before_rew}->{rows_after_rew})",
        len(ab4) >= 1 and rows_after_rew > rows_before_rew,
    )
    # Test Discard on a brief throwaway Take, then let replacement grow
    lib.key("t", wait=0.6)
    time.sleep(3)
    lib.key("x", wait=0.8)
    time.sleep(4)
    raw4b = lib.picture("guide-step4-after-discard")
    txt4b = lib.ocr_text(lib.words(raw4b))
    check_step_words(4, steps, [txt4a, txt4_alt, txt4b], skip_extra=("OUT",))

    # Step 5: Record Two More Parts (+ Segment, Good, Note, SEGMENTS, PREVIEW ESC, Stop Streaming -> NO VIDEO + stopped text)
    lib.key("n", wait=1.0)
    time.sleep(7)
    lib.key("m", wait=0.5)
    lib.key("c", wait=0.5)
    lib.key("n", wait=1.0)
    time.sleep(6)
    _, npos, _ = lib.wait_text(["NOTE"], limit=5, region=(1040, 450, 1440, 720))
    if npos:
        lib.click_xy(1200, npos[1] + 28, wait=0.4)
        lib.type_text("guide note")
        lib.click_xy(500, 65, wait=0.8)
    raw5a = lib.picture("guide-step5-recording")
    txt5a = lib.ocr_text(lib.words(raw5a))
    # Preview earlier Take to verify PREVIEW ESC
    icons5 = lib.find_play_icons(raw5a)
    if icons5:
        lib.click_xy(icons5[0][0], icons5[0][1], wait=1.2)
    raw5b = lib.picture("guide-step5-preview-esc")
    txt5b = lib.ocr_text(lib.words(raw5b))
    pill_ok, pill_info = has_preview_esc_pill(raw5b)
    insp_preview = "previewing" in txt5b.lower() and "no take" not in txt5b.lower()
    lib.say(
        f"step 5: PREVIEW ESC pill visible by position+colour and inspector shows PREVIEWING ({pill_info} insp={insp_preview})",
        pill_ok and insp_preview,
    )
    lib.key("Escape", wait=0.8)
    # Stop OBS to verify NO VIDEO and "The stream stopped. Start streaming in OBS."
    lib.stop_obs()
    time.sleep(3.5)
    raw5c = lib.picture("guide-step5-stopped")
    txt5c = lib.ocr_text(lib.words(raw5c))
    check_step_words(5, steps, [txt5a, txt5b, txt5c], skip_extra=("OBS", "PREVIEW ESC"))

    # Step 6: Review and Choose Your Takes (SEGMENTS, G -> Good, X -> Discard, Ctrl+Z Undo, Ctrl+Shift+Z Redo)
    icons6 = lib.find_play_icons(raw5c)
    if icons6:
        lib.click_xy(icons6[0][0], icons6[0][1], wait=1.0)
    lib.key("g", wait=0.8)
    raw6a = lib.picture("guide-step6-good")
    txt6a = lib.ocr_text(lib.words(raw6a))
    lib.key("x", wait=0.8)
    lib.key("ctrl+z", wait=1.0)
    lib.key("ctrl+shift+z", wait=1.0)
    raw6b = lib.picture("guide-step6-redo")
    txt6b = lib.ocr_text(lib.words(raw6b))
    check_step_words(6, steps, [txt6a, txt6b])

    # Step 7: Export to MP4 (Quick export menu in Capture + Export tab + Export MP4 + Save)
    # Open the dropdown arrow beside Export at bottom-right of Capture
    raw7_cap = lib.picture()
    exp_btn = lib.find_orange_button(raw7_cap, region=(1260, 830, 1435, 895))
    if exp_btn:
        # Dropdown arrow sits on the right edge of the orange Export split button
        lib.click_xy(exp_btn[0] + 44, exp_btn[1], wait=0.8)
    else:
        lib.click_xy(1412, 865, wait=0.8)
    raw7_menu = lib.picture("guide-step7-quick-menu")
    txt7_menu = lib.ocr_text(lib.words(raw7_menu))
    lib.key("Escape", wait=0.5)

    # Switch to Export-Prep (Ctrl+4) and verify Export tab + Export MP4 button
    lib.key("ctrl+4", wait=1.2)
    raw7_prep = lib.picture("guide-step7-export-prep")
    txt7_prep = lib.ocr_text(lib.words(raw7_prep))

    # Open Save dialog, verify Save button on screen, and finish export
    dest = "/rf/exports/guide.mp4"
    lib.tools("xdotool", "mousemove", "1430", "890")
    btn = lib.find_orange_button(raw7_prep, region=(0, 820, 260, 895))
    if btn:
        lib.click_xy(btn[0], btn[1], wait=1.2)
    else:
        lib.key("e", wait=1.2)
    dlg_wid = ""
    for _ in range(30):
        dlg_wid = lib.tools_sh("wmctrl -l | grep -iE 'Export MP4|Save' | awk '{print $1}' | head -n 1").strip()
        if dlg_wid:
            break
        time.sleep(0.3)
    raw7_dlg = lib.picture("guide-step7-save-dialog")
    txt7_dlg = lib.ocr_text(lib.words(raw7_dlg))
    check_step_words(7, steps, [txt7_menu, txt7_prep, txt7_dlg])

    exported = False
    if dlg_wid:
        lib.tools("xdotool", "windowactivate", "--sync", dlg_wid)
        time.sleep(0.4)
        lib.key("ctrl+a", wait=0.2)
        lib.key("BackSpace", wait=0.2)
        lib.type_text(dest, delay_ms=15)
        lib.key("Return", wait=1.0)
        end = time.time() + 90
        last_sz = -1
        stable = 0
        while time.time() < end:
            sz_s = lib.app_sh(f"stat -c %s '{dest}' 2>/dev/null || echo -1").strip()
            sz = int(sz_s) if sz_s.lstrip("-").isdigit() else -1
            running_ff = "yes" in lib.app_sh("pgrep -x ffmpeg >/dev/null && echo yes || true")
            if sz > 1000 and sz == last_sz and not running_ff:
                stable += 1
                if stable >= 2:
                    exported = True
                    break
            else:
                stable = 0
            last_sz = sz
            time.sleep(0.7)
    lib.picture("guide-step7-done")
    lib.say("step 7: exported guide.mp4 cleanly", exported)
    if exported:
        a = lib.analyze_app_mp4(dest)
        lib.say(
            f"step 7: guide.mp4 decoded cleanly (frames={a['frame_count']} chapters={len(a['chapters'])} seeks={a['seeks_ok']}/{a['seeks_total']})",
            a["bad_frames"] == 0 and a["duplicates"] == 0 and a["frame_count"] >= 600 and len(a["chapters"]) >= 3 and a["seeks_ok"] == a["seeks_total"],
        )

    lib.finish("guide")


if __name__ == "__main__":
    main()
