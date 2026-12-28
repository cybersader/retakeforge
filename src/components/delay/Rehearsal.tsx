import { createSignal, For, onCleanup, onMount } from "solid-js";
import { render } from "solid-js/web";

/** Each step stays at least this long, which is longer than any fade of the controls. */
const STEP_MS = 350;
/** And until this many pictures in a row were drawn without a delay. */
const CALM_FRAMES = 4;
const CALM_MS = 50;
/** A slow computer never gets calm. Then it ends here, whatever was drawn until then. */
const AT_MOST_MS = 5000;

/** The first time a computer draws the controls, with their rounded corners, blur and fades, it can take half a
 * second without a graphics card. Then the delayed video stands still just as it begins, and once more when the
 * controls fade out. So they are drawn here while a moment is still held, behind a cover: shown, faded out, shown.
 * It holds no video, does nothing and is gone before the delayed video begins. */
export function Rehearsal() {
  let host!: HTMLDivElement;
  const [step, setStep] = createSignal(0);
  onMount(() => {
    // A shadow root, so nothing in the page ever finds a second badge or a second Save button.
    const root = host.attachShadow({ mode: "open" });
    let close: (() => void) | undefined;
    try {
      const sheet = new CSSStyleSheet();
      sheet.replaceSync([...document.styleSheets].flatMap(one => [...one.cssRules]).map(rule => rule.cssText).join("\n"));
      root.adoptedStyleSheets = [sheet];
      close = render(() => <Controls gone={step() === 1} />, root);
    } catch { return; } // It only saves time, so without it everything still works.
    let frame = 0, began = performance.now(), last = began, calm = 0;
    const ends = began + AT_MOST_MS;
    const next = (now: number) => {
      calm = now - last < CALM_MS ? calm + 1 : 0;
      last = now;
      if (calm >= CALM_FRAMES && now - began >= STEP_MS) { setStep(done => done + 1); began = now; calm = 0; }
      if (now >= ends) setStep(3);
      if (step() < 3) frame = requestAnimationFrame(next);
      else { close?.(); close = undefined; }
    };
    frame = requestAnimationFrame(next);
    onCleanup(() => { cancelAnimationFrame(frame); close?.(); });
  });
  return <div class="rf-rehearsal" data-rf-rehearsal={step() < 3 ? "true" : "done"} inert aria-hidden="true">
    <div class="rf-rehearsal-shapes" ref={host} />
    <div class="rf-rehearsal-cover" />
  </div>;
}

/** The same classes as the real controls of `LookBackOverlay` and `SaveRangeTray`, so the same things are drawn. */
function Controls(props: { gone: boolean }) {
  const strip = (canvas: HTMLCanvasElement) => {
    canvas.width = 912; canvas.height = 60;
    const tile = document.createElement("canvas");
    tile.width = 192; tile.height = 108;
    tile.getContext("2d")?.fillRect(0, 0, 192, 108);
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    ctx.save(); ctx.beginPath(); ctx.rect(0, 0, 400, 60); ctx.clip();
    ctx.drawImage(tile, 10, 10, 170, 90, 0, 0, 107, 60);
    ctx.restore();
  };
  return <div class="rf-capture absolute inset-0">
    <div class="lb">
      <div class="lb-badge rf-num"><i class="lb-lamp" /><span class="lb-badge-mode">Live Delay</span> <span class="lb-badge-value">1234567890s</span></div>
      <div class="lb-tray lb-tray--range"><div class="lb-panel" data-hidden={props.gone ? "hidden" : undefined}>
        <div class="lb-range" data-state="live">
          <div class="lb-range-strip">
            <canvas ref={strip} /><i class="lb-range-shade" style={{ left: "0", width: "40%" }} /><i class="lb-range-gone" style={{ width: "20%" }} />
            <div class="lb-range-whole" style={{ left: "50%", width: "20%" }} /><div class="lb-range-start" style={{ left: "50%" }} /><div class="lb-range-end" style={{ left: "70%" }} /><i class="lb-range-head" style={{ left: "80%" }} />
          </div>
          <div class="lb-range-axis rf-num"><span style={{ left: "40%" }}>10 s</span><span style={{ left: "100%" }}>Now</span></div>
        </div>
        <div class="lb-dock">
          <span class="lb-where rf-num">1234567890 s back</span>
          <button><svg viewBox="0 0 24 24"><path d="M4 10a8.5 8.5 0 1 1 2 8M4 4v6h6" /></svg>-10s</button>
          <button class="lb-play"><svg viewBox="0 0 24 24"><path fill="currentColor" stroke="none" d="M5 4h5v16H5zM14 4h5v16h-5z" /></svg></button>
          <div class="lb-rates"><For each={[1, .5, .25]}>{rate => <button aria-pressed={rate === 1}>{rate}x</button>}</For></div>
          <button class="lb-live" aria-pressed="true"><i class="lb-lamp" />Live</button><span class="lb-range-tip">Drag an edge to change the clip.</span>
          <div class="lb-save-slot"><button class="lb-save">Save 1234567890s</button></div>
        </div>
      </div></div>
    </div>
    <div class="rf-stage-actions" inert={props.gone}><button class="rf-stage-action-btn">Saved clips</button></div>
  </div>;
}
