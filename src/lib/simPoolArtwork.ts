// Every pixel of the simulated camera depends on display PTS, never on the animation clock.
// Rewinding, freezing and stepping therefore revisit exactly the same poses and ripples.
export function drawPool(c: CanvasRenderingContext2D, frame: number) {
  const t = frame / 30;
  const cycle = t % 5.6;
  const flight = Math.max(0, Math.min(1, (cycle - 1.1) / 2.5));
  const splash = cycle - 3.6;
  const rect = (x: number, y: number, w: number, h: number, fill: string | CanvasGradient) => {
    c.fillStyle = fill;
    c.fillRect(x, y, w, h);
  };
  const line = (x: number, y: number, x2: number, y2: number, width: number, color: string) => {
    c.beginPath(); c.moveTo(x, y); c.lineTo(x2, y2);
    c.strokeStyle = color; c.lineWidth = width; c.stroke();
  };
  const gradient = (top: number, bottom: number, a: string, b: string) => {
    const g = c.createLinearGradient(0, top, 0, bottom);
    g.addColorStop(0, a); g.addColorStop(1, b);
    return g;
  };
  c.lineCap = "butt";
  rect(0, 0, 1280, 640, gradient(0, 450, "#26495f", "#a0bfbd"));
  // Clerestory windows, trusses, lane pennants and the tiled far wall.
  const sky = gradient(0, 216, "#628baa", "#d5eae1");
  for (let x = -50; x < 1280; x += 152) {
    rect(x, 0, 141, 214, sky);
    rect(x + 68, 0, 4, 214, "#48677a");
    rect(x, 103, 141, 5, "#48677a");
    line(x, 0, x + 141, 214, 5, "#34566a88");
    rect(x - 11, 0, 9, 392, "#294c61aa");
  }
  rect(0, 214, 1280, 15, "#244156");
  rect(0, 279, 1280, 111, "#83acb4");
  for (let i = 0; i < 1280; i += 22) rect(i, 279, 1, 110, "#51728055");
  for (let j = 279; j < 390; j += 22) rect(0, j, 1280, 1, "#51728055");
  rect(0, 325, 1280, 21, "#315871");
  rect(0, 385, 1280, 18, "#e2e4d7");
  for (let i = 0; i < 31; i++) {
    const x = i * 44 - 12, y = 180 + 42 * Math.sin(x / 1280 * Math.PI);
    c.fillStyle = i % 2 ? "#214968" : "#f3ead4";
    c.beginPath(); c.moveTo(x, y); c.lineTo(x + 38, y); c.lineTo(x + 19, y + 41); c.fill();
  }
  rect(0, 403, 1280, 237, gradient(403, 640, "#16baca", "#035780"));
  for (let row = 0; row < 22; row++) {
    for (let i = 0; i < 20; i++) {
      const phase = i * 17 + row * 43;
      const x = i * 69 + Math.sin(phase + t) * 27;
      const y = 409 + row * 10 + 4 * Math.cos(phase * 2 + t * 1.6);
      line(x, y, x + 10 + 30 * Math.abs(Math.cos(t + phase)), y + 2, 1 + row / 12,
        (i + row) % 3 ? "#c6ffff42" : "#004e793d");
    }
  }
  for (let i = 0; i < 70; i++) rect(i * 19, 422 + Math.sin(t * 2 + i / 4), 17, 6, i % 8 < 4 ? "#14608a" : "#f4f7d7");
  // Side-on springboard, fulcrum and deck.
  rect(0, 367, 155, 273, "#203e56");
  rect(0, 366, 166, 15, "#c8dbd9");
  rect(70, 302, 59, 64, "#184961");
  line(104, 360, 212, 301, 14, "#193c50");
  for (const x of [18, 119, 198]) line(x, 216, x, 300, 6, "#d7e4db");
  line(0, 216, 201, 216, 7, "#d7e4db");
  const bend = cycle < 1.1 ? 11 * Math.sin(cycle / 1.1 * Math.PI) : 0;
  line(0, 300, 350, 300 + bend, 15, "#17415b");
  line(0, 293, 350, 293 + bend, 7, "#b6f3cb");
  const arcY = (u: number) => 234 + u * 195 - 780 * u * (1 - u);
  c.lineCap = "round";
  for (let i = 0; i <= 38 * flight; i++) {
    const u = i / 38;
    line(338 + u * 535, arcY(u), 340 + u * 535, arcY(u), 4, "#ffffff99");
  }
  if (splash < 0.19) {
    c.save();
    c.beginPath(); c.rect(0, 0, 1280, 460); c.clip();
    c.translate(338 + flight * 535, arcY(flight) + bend + 530 * Math.max(0, splash));
    const tuck = Math.sin(Math.PI * flight) ** 2;
    c.rotate(Math.PI * (flight - Math.sin(2 * Math.PI * flight) / 8) * 3);
    const skin = "#9a4c2b";
    line(0, -24, 0, 9, 23, "#112337");
    line(0, -8, 0, 0, 23, "#e85725");
    line(0, 14, 25 * tuck, 31 - 44 * tuck, 12, skin);
    line(25 * tuck, 31 - 44 * tuck, -6 * tuck, 51 - 55 * tuck, 9, skin);
    line(0, -21, 22 * tuck, -49 + 42 * tuck, 8, skin);
    line(22 * tuck, -49 + 42 * tuck, 0, -65 + 69 * tuck, 6, skin);
    line(3, -35, 3, -38, 18, skin);
    line(-1, -41, 4, -43, 14, "#f17131");
    c.restore();
  }
  if (splash >= 0) {
    c.save();
    c.globalAlpha = Math.max(0, 1 - splash / 2);
    for (let i = 0; i < 5; i++) {
      c.beginPath(); c.ellipse(873, 460, 16 + splash * 114 + i * 15, 5 + splash * 19 + i * 3, 0, 0, Math.PI * 2);
      c.lineWidth = 3; c.strokeStyle = "#cafcff"; c.stroke();
    }
    for (let i = 0; i < 48; i++) {
      const y = 460 - (140 + 250 * Math.abs(Math.cos(i))) * splash + 370 * splash ** 2;
      if (y < 460) rect(873 + 130 * splash * Math.sin(i * 4), y, 5, 8, "#e7ffff");
    }
    c.restore();
  }
}
