import { checks, groups, kinds, pages, type Option } from './equipment';
import type { PartId } from './setupPlan';

export type Camera = { k: string; port: string; test: 'unknown' | 'pass' | 'fail'; preferred?: boolean };
export interface Inventory {
  pc: string;
  body: string;
  out: string;
  cams: Camera[];
  camState: string;
  screen: string;
  inp: string;
  wires: string[];
  wireState: string;
  extra: string[];
  extraState: string;
}
export const empty = (): Inventory => ({
  pc: 'unknown',
  body: 'laptop',
  out: '',
  cams: [],
  camState: 'unknown',
  screen: 'unknown',
  inp: '',
  wires: [],
  wireState: 'unknown',
  extra: [],
  extraState: 'unknown',
});
export const good = (key: string) => ['Use it', 'Use it with an adapter'].includes(kinds[key]?.verdict);
export const pcOK = (s: Inventory) => good(s.pc) || s.pc === 'g18';
export const tvOK = (s: Inventory) => good(s.screen) && s.inp !== 'dp' && s.screen !== 'g32';
export const hasIR = (s: Inventory) => ['g43', 'g44', 'g45'].some((key) => s.extra.includes(key));
export const smallCable = (c?: Camera) =>
  (({ mini: 'small', micro: 'tiny', hdmi: 'fullcam' }) as const)[c?.port as 'mini' | 'micro' | 'hdmi'];
export const working = (c?: Camera) => !!c && good(c.k) && c.port !== 'net' && c.test !== 'fail';
const tape = (c?: Camera) => ['c8', 'c9'].includes(c?.k ?? '');
export const best = (s: Inventory) =>
  s.cams.find((c) => c.preferred && working(c)) ||
  // A tape camera still needs a trial, so any other working camera comes first.
  s.cams.find((c) => working(c) && !tape(c)) ||
  s.cams.find(working) ||
  s.cams.find((c) => c.test === 'fail') ||
  s.cams[0];
export const camTitle = (c: Camera) =>
  c.k === 'c0'
    ? `${c.port === 'mini' ? 'Mini' : c.port === 'micro' ? 'Micro' : 'Full'} HDMI camcorder`
    : kinds[c.k].name;
export function cameraRule(c: Camera) {
  if (c.test === 'fail') return kinds.c7;
  if (c.k === 'c2') {
    if (c.port === 'bnc') return kinds.c3;
    if (c.port === 'net') return kinds.c14;
    if (c.port === 'hdmi') return kinds.c0;
  }
  return kinds[c.k];
}
export const extras: Option[] = [
  ['box', kinds.dead.name, '', 'dead'],
  ['remote', kinds.g43.name, 'Curved sides, no microphone button', 'g43'],
  ['box', kinds.g0.name, 'Previously activated and still pauses live TV', 'g0'],
  ['capture', kinds.receiver.name, 'Small receiver for infrared remotes', 'receiver'],
];
export function wireChoices(s: Inventory): Option[] {
  const c = best(s),
    items: Option[] = [];
  if (smallCable(c))
    items.push(
      [
        'wire:' + c.port,
        c.port === 'mini'
          ? 'One small end and one wide end'
          : c.port === 'micro'
            ? 'One tiny end and one wide end'
            : 'A wide plug at each end',
        'Camera cable to the capture adapter',
        smallCable(c),
      ],
      ['capture', 'A stick with HDMI IN and USB', 'USB 3.0 capture adapter', 'captured'],
    );
  if (c?.k === 'c4')
    items.push(['box', 'Continuous camera power supply', 'Matches the camera model', 'power']);
  if (c?.port === 'bnc' && good(c.k))
    items.push(['capture', 'SDI capture device', 'Check for SDI IN and USB.', 'converter']);
  items.push([
    'wire:hdmi',
    c?.port === 'hdmi' ? 'Another wide plug at each end' : 'Wide plug at each end',
    'Short HDMI cable for the screen',
    'g34',
  ]);
  if (['dp', 'usbc'].includes(s.out))
    items.push([
      'lead',
      'A cable or adapter from the computer',
      s.out === 'dp' ? 'DisplayPort to HDMI' : 'USB-C video to HDMI',
      'outAdapter',
    ]);
  if (['vga', 'dvi'].includes(s.inp))
    items.push([
      'lead',
      'A matching screen adapter',
      s.inp === 'vga' ? 'Active HDMI to VGA' : 'HDMI to DVI',
      'screenAdapter',
    ]);
  return items;
}
export function setScreen(s: Inventory, answer: string) {
  const [key, input] = answer.split(':');
  s.screen = key;
  s.inp = input || (['g27', 'g29', 'hdmiscreen'].includes(key) ? 'hdmi' : key === 'g30' ? 'vga' : '');
}

// Only answers travel in the link. Reconstruct every label, verdict and cost locally.
export function encode(s: Inventory) {
  return [
    'v1',
    s.pc,
    s.body,
    s.out,
    s.cams.map((c) => [c.k, c.port, c.test, c.preferred ? '1' : '0'].join(':')).join(',') || s.camState,
    s.screen + (s.screen === 'g31' ? ':' + s.inp : ''),
    s.wires.join(',') || s.wireState,
    s.extra.join(',') || s.extraState,
  ].join('~');
}
const terminals = (stage: number) =>
  new Set([
    'none',
    'unknown',
    ...Object.values(pages)
      .filter((p) => p[0] === stage)
      .flatMap((p) => p[3].map((o) => o[3]))
      .filter((k) => Object.hasOwn(kinds, k.split(':')[0])),
  ]);
const computers = terminals(0),
  cameras = terminals(1),
  screens = terminals(2);
const allowedExtras = new Set([...extras.map((o) => o[3]), ...groups.flatMap((g) => g[1])]);
const blank = (key: string) => key === 'none' || key === 'unknown';
function selection(raw: string, allowed: Set<string>) {
  if (blank(raw)) return [];
  const keys = raw.split(',');
  if (new Set(keys).size === keys.length && keys.every((k) => allowed.has(k))) return keys;
}
export const maxCameras = 12;
export function decode(raw: string): Inventory | undefined {
  if (!raw || raw.length > 1400) return;
  const fields = raw.split('~');
  if (fields.length !== 8 || fields[0] !== 'v1') return;
  const [, pc, body, out, cam, screen, wires, extra] = fields;
  const s = { ...empty(), pc, body, out };
  if (!computers.has(pc) || !['laptop', 'desktop'].includes(body) || !screens.has(screen)) return;
  if (pcOK(s) ? !pages.output[3].some((o) => o[3] === 'out-' + out) : out !== '') return;
  setScreen(s, screen);
  s.camState = blank(cam) ? cam : 'owned';
  if (!blank(cam))
    for (const token of cam.split(',')) {
      const [k, port, test, preferred] = token.split(':');
      if (s.cams.length >= maxCameras || blank(k) || !cameras.has(k + (port ? ':' + port : ''))) return;
      if (test !== 'pass' && test !== 'fail' && test !== 'unknown') return;
      const c = { k, port, test, preferred: preferred === '1' } as Camera;
      if (test !== 'unknown' && (!smallCable(c) || !['g27', 'g29', 'hdmiscreen'].includes(s.screen)))
        return;
      if (c.preferred && s.cams.some((x) => x.preferred)) return;
      s.cams.push(c);
    }
  // A failed test can change the preferred route. Cables for both cameras are still owned.
  const allowedWires = new Set(
    [s, ...s.cams.map((c) => ({ ...s, cams: [c] }))].flatMap((i) => wireChoices(i).map((o) => o[3])),
  );
  const w = selection(wires, allowedWires),
    e = selection(extra, allowedExtras);
  if (!w || !e) return;
  s.wires = w;
  s.extra = e;
  s.wireState = w.length ? 'owned' : wires;
  s.extraState = e.length ? 'owned' : extra;
  if (encode(s) === raw) return s;
}

export function assess(s: Inventory) {
  const c = best(s),
    eligible = working(c),
    missing: PartId[] = [],
    hold: string[] = [],
    loan: string[] = [];
  const own = (id: string) => s.wires.includes(id) || s.extra.includes(id);
  const owned: { name: string; rule: string; art: string; note: string; verdict: string }[] = [];
  const seen = new Set<string>();
  function add(key: string, name = kinds[key].name, rule = kinds[key], art = kinds[key].art) {
    const note = seen.has(rule.note) ? '' : rule.note;
    seen.add(rule.note);
    owned.push({
      name,
      rule: Object.keys(kinds).find((k) => kinds[k] === rule)!,
      art,
      note,
      verdict: rule.verdict,
    });
  }
  if (kinds[s.pc]) add(s.pc, undefined, undefined, s.body === 'desktop' ? 'desktop' : kinds[s.pc].art);
  if (s.pc === 'unknown')
    hold.push('Ask IT whether the computer runs 64-bit Windows or Linux, or has an Apple M chip.');
  else if (!pcOK(s)) missing.push('computer');
  else {
    if (!s.out || s.out === 'unknown') hold.push(checks.output);
    if (s.pc === 'g24') missing.push('drive');
    if (['dp', 'usbc'].includes(s.out) && !own('outAdapter'))
      missing.push(s.out === 'dp' ? 'dp' : 'usbout');
  }
  for (const camera of s.cams) add(camera.k, camTitle(camera), cameraRule(camera));
  if (!eligible) {
    if (s.camState === 'unknown') hold.push(checks.socket);
    else if (c?.test === 'fail') hold.push(kinds.c7.note);
    else missing.push('web');
  } else if (smallCable(c)) {
    if (!own('captured')) missing.push('captured');
    const cable = smallCable(c);
    if (!own(cable)) {
      if (cable === 'fullcam') loan.push('Borrow a short HDMI cable for the camera.');
      else missing.push(cable);
    }
    if (c.k === 'c4' && !own('power')) missing.push('power');
  } else if (c.port === 'bnc' && !own('converter')) missing.push('converter');
  else if (tape(c)) hold.push(cameraRule(c).note);
  if (kinds[s.screen]) add(s.screen);
  if (s.screen === 'unknown') hold.push(checks.screen);
  else if (s.screen === 'g33') hold.push('Ask staff to enable the locked input before ordering a screen.');
  else if (s.screen === 'g32') hold.push('Ask the operator to confirm the scoreboard input and converter.');
  else if (s.inp === 'dp')
    hold.push('Check the exact HDMI to DisplayPort converter with the monitor owner.');
  else if (!tvOK(s)) missing.push(own('g53') ? 'screen' : 'tv');
  else if (!own('screenAdapter') && (s.inp === 'vga' || s.inp === 'dvi')) missing.push(s.inp);
  if (s.wireState === 'unknown') hold.push(checks.wire);
  else if (!own('g34') && !own('g36') && s.out !== 'dp' && s.inp !== 'dvi' && s.screen !== 'unknown')
    loan.push('Borrow a short HDMI cable for the screen.');
  for (const key of s.wires) {
    if (key === 'fullcam') add('g34', 'HDMI cable for the camera');
    else if (key === 'screenAdapter') add('outAdapter', 'Screen adapter');
    else if (key === 'g34') add('g34', 'HDMI cable for the screen');
    else add(key);
  }
  for (const key of s.extra) add(key);
  if (own('g59')) hold.unshift('Have the facility electrician check the power location first.');
  const route = [
    eligible ? camTitle(c) : missing.includes('web') ? 'USB webcam' : 'Camera to check',
    pcOK(s) ? kinds[s.pc].name : missing.includes('computer') ? 'Refurbished mini PC' : 'Computer to check',
    tvOK(s)
      ? kinds[s.screen].name
      : missing.includes('tv')
        ? 'TV and cart'
        : missing.includes('screen')
          ? 'HDMI TV'
          : 'Screen to check',
  ];
  const hdmi = !!(eligible && smallCable(c)),
    tvTest = hdmi && ['g27', 'g29', 'hdmiscreen'].includes(s.screen);
  const device = hdmi ? checks.capture : eligible && c.port === 'bnc' ? checks.sdi : checks.usb;
  const next =
    hold[0] ||
    (tvTest && c.test !== 'pass'
      ? checks.tv
      : !pcOK(s)
        ? 'Borrow a 64-bit computer first. Try it with a USB webcam before ordering equipment.'
        : ['g16', 'g24', 'g18'].includes(s.pc)
          ? checks.pc
          : !eligible
            ? 'Borrow a USB webcam before buying one. Check the whole attempt fits in the picture.'
            : !tvOK(s)
              ? 'Try Replay on a borrowed HDMI screen before buying one.'
              : device);
  return {
    c,
    hdmi,
    tvTest,
    route,
    owned,
    missing,
    hold,
    loan,
    next,
    later: [checks.install, device, checks.delay].filter((t) => t !== next),
    ready: !hold.length,
  };
}
