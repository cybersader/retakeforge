import { expect, test } from 'bun:test';
import { resolveDelayRemoteKey } from '../../src/lib/delayRemoteKeys';
import { bindings, globalShortcutBindings, matchGlobalShortcutKey, matchRemoteKey } from '../src/components/remoteKeys';
import { plan } from '../src/components/setupPlan';

// Compare against the app only in repository tests, not in the standalone docs build.
const context = { hudHidden: true, overlayOpen: false, targetEditable: false, targetInteractive: false };
function roomAction(event) {
  const action = resolveDelayRemoteKey(event, context);
  if (!action) return null;
  switch (action.kind) {
    case 'toggle_pause': return 'Play / pause';
    case 'play': return 'Play';
    case 'pause': return 'Pause';
    case 'rewind_10s': return 'Jump back 10 seconds';
    case 'scrub': {
      const seconds = Math.abs(action.deltaMs) / 1000;
      return `Scrub ${action.deltaMs < 0 ? 'back' : 'forward'} ${seconds} second${seconds === 1 ? '' : 's'}`;
    }
    case 'set_frames': return action.open
      ? 'Choose part of clip to save (or open Frames when Save always keeps the last 6 seconds)'
      : 'Go to Save (or close Frames when Save always keeps the last 6 seconds)';
    case 'cycle_speed': return 'Cycle speed: 1x → 0.5x → 0.25x → 1x';
    case 'return_live': return 'Return to Live Delay';
    case 'back': return 'Back: leave Look-Back, hide the controls, or open the menu';
    case 'jump_oldest': return 'Jump to oldest buffered frame';
    case 'save': return 'One-button Save';
    default: throw new Error(`Update the docs for ${action.kind}`);
  }
}

test('reference and tester match Room TV key and code precedence, including Shift and unmapped input', () => {
  const tokens = new Set([
    ...bindings.flatMap(row => [...row.keys, ...row.codes]),
    '', 'Unidentified', 'MediaPlayPause', 'MediaPlay', 'MediaPause', ' ', 'Space', 'Enter', 'NumpadEnter',
    'MediaRewind', 'KeyJ', 'ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'MediaFastForward', 'KeyV',
    'End', 'Escape', 'BrowserBack', 'GoBack', 'Backspace', 'Home', 'MediaRecord', 'KeyS', 'F13', 's', 'j', 'v',
  ]);
  for (const key of tokens) for (const code of tokens) for (const shiftKey of [false, true]) {
    const event = { key, code, shiftKey };
    expect(matchRemoteKey(event)).toBe(roomAction(event));
  }
  for (const flag of ['ctrlKey', 'metaKey', 'altKey', 'defaultPrevented']) {
    const event = { key: 's', code: 'KeyS', [flag]: true };
    expect(matchRemoteKey(event)).toBe(roomAction(event));
  }
});

test('Remote Key Tester distinguishes Stage 2A-1 unfocused F14 to F16 shortcuts from unmapped keys', () => {
  expect(globalShortcutBindings.map(row => row.keys[0])).toEqual(['F14', 'F15', 'F16']);
  expect(matchGlobalShortcutKey({ key: 'F16', code: 'F16' })).toContain('Cycle speed');
  for (const key of ['F14', 'F15', 'F16']) {
    expect(matchRemoteKey({ key, code: key })).toBeNull();
    expect(matchGlobalShortcutKey({ key, code: key })).toContain('Stage 2A-1');
    expect(matchGlobalShortcutKey({ key, code: key, ctrlKey: true })).toBeNull();
  }
  expect(matchGlobalShortcutKey({ key: 'F13', code: 'F13' })).toBeNull();
  expect(matchGlobalShortcutKey({ key: 'F17', code: 'F17' })).toBeNull();
});

// Reused equipment makes each individual purchase visible in the total.
function setup(options = {}) {
  return plan(new URLSearchParams({
    venue: 'pool', node: 'laptop', camera: 'obs', display: 'tv', remotes: 'none', view: 'blueprint', ...options,
  }));
}

const notes = options => setup(options).notes.join(' ');

test('old and new blueprint IDs round-trip with the expected Day 1 prices', () => {
  const prices = {
    venue: { pool: '$0', outdoor: '$0', gym: '$0', desk: '$0' },
    node: { laptop: '$0', mini: '$140 to $250', micro: '$80 to $160', mac: '$350 to $599', unsure: '$140 to $250' },
    camera: { hdmi: '$20 to $130', hdmi_sdi: '$240 to $400', usb: '$70 to $200', obs: '$0' },
    display: { tv: '$0', tv_cart: '$290 to $530', tv_bright: '$900 to $2,000', mirrored: '$40 to $210', satellite: '$0', desk: '$0' },
    remotes: { none: '$0', media: '$12 to $30', clicker: '$15 to $45', ir: '$33', wired_button: '$25 to $55', pedal: '$20 to $60', cec: '$0', phone: '$0' },
  };
  for (const [key, choices] of Object.entries(prices)) {
    for (const [id, price] of Object.entries(choices)) {
      const result = setup({ [key]: id });
      expect(result.validShared).toBe(true);
      expect(result.query.get(key)).toBe(id);
      expect(result.dayOne).toBe(price);
      expect(result.estimate).toBe(id === 'cec' ? '$0 to $55' : price);
      expect(plan(new URLSearchParams(`${result.query}&view=blueprint`)).query.toString()).toBe(result.query.toString());
    }
  }
});

test('legacy shared links keep multiple controls, discard duplicates and reject unknown IDs', () => {
  const old = plan(new URLSearchParams('venue=gym&node=unsure&camera=usb&display=desk&remotes=ir%2Cphone&view=blueprint'));
  expect(old.validShared).toBe(true);
  expect(old.query.get('remotes')).toBe('ir,phone');
  const invalid = setup({ camera: 'unknown', remotes: 'phone,bad,phone' });
  expect(invalid.validShared).toBe(false);
  expect(invalid.query.get('camera')).toBe('hdmi');
  expect(invalid.query.get('remotes')).toBe('phone');
  expect(setup({ remotes: 'none,ir' }).query.get('remotes')).toBe('ir');
  expect(setup({ remotes: '' }).query.get('remotes')).toBe('none');
  expect(plan(new URLSearchParams()).validShared).toBe(false);
});

test('Day 1 counts each receiver once, separates CEC and excludes unpriced Satellite players', () => {
  const mixed = setup({ remotes: 'media,clicker,ir,ir,phone,cec,pedal,wired_button', display: 'satellite' });
  expect(mixed.validShared).toBe(true);
  expect(mixed.dayOne).toBe('$105 to $223');
  expect(mixed.estimate).toBe('$105 to $278');
  expect(mixed.gear.filter(item => item.stage).map(item => [item.id, item.stage])).toEqual([['satellite', 3], ['cec', 2]]);
  expect(mixed.satellite).toBe(true);
  expect(mixed.notes.join(' ')).toMatch(/\/api\/tv\/v1, Slice 1.*disabled.*local TLS.*Slice 2.*excluded/);
});

test('a shared HDMI splitter is Day 1, not desktop mirroring or a network player', () => {
  const result = setup({ node: 'micro', camera: 'hdmi_sdi', display: 'mirrored', remotes: 'wired_button,ir' });
  expect(result.dayOne).toBe('$418 to $858');
  expect(result.estimate).toBe(result.dayOne);
  expect(result.satellite).toBe(false);
  const text = result.notes.join(' ');
  expect(text).toContain('DisplayPort-to-HDMI');
  expect(text).toMatch(/EDID DIP switch.*1080p60/);
  expect(text).toMatch(/Extended displays, never mirroring.*Private Library/);
  expect(text).not.toContain('/api/tv/v1');
  expect(notes({ display: 'desk' })).toMatch(/later connect.*Extended displays/);
});

test('wet-deck hazards and outdoor glare follow venue and equipment selections', () => {
  for (const venue of ['pool', 'outdoor']) {
    const result = setup({ venue, remotes: 'pedal' });
    const text = result.notes.join(' ');
    expect(text).toMatch(/GFCI.*NEC Article 680/);
    expect(text).toMatch(/dry storage.*Chloramines.*ASHRAE/);
    expect(result.cautions.get('pedal')).toMatch(/Wet-deck hazard.*IP67/);
    expect(result.notes).toContain(result.cautions.get('pedal'));
    expect(notes({ venue, remotes: 'wired_button' })).not.toContain('Wet-deck hazard');
  }
  for (const venue of ['gym', 'desk']) {
    expect(notes({ venue, remotes: 'pedal' })).not.toMatch(/Wet-deck hazard|GFCI|ASHRAE/);
  }
  for (const display of ['tv', 'tv_cart']) {
    const result = setup({ venue: 'outdoor', display });
    expect(result.cautions.get(display)).toMatch(/Glare.*direct sunlight/);
    expect(result.notes).toContain(result.cautions.get(display));
    expect(notes({ venue: 'pool', display })).not.toContain('Glare');
  }
  expect(notes({ venue: 'outdoor', display: 'tv_bright' })).not.toContain('Glare');
});

test('HDMI traps, Direct Capture cadence and experimental OS warnings are conditional', () => {
  for (const camera of ['hdmi', 'hdmi_sdi']) {
    const text = notes({ camera, node: 'mini' });
    expect(text).toMatch(/MS2130 USB 3.0.*Avoid MS2109 USB 2.0/);
    expect(text).toContain('Sony HDR-CX405');
    expect(text).toMatch(/accepts 30 or 29\.97 fps, not 60 fps/);
    expect(text).toContain('Physical HDMI timing is not yet qualified');
  }
  expect(notes({ camera: 'hdmi_sdi' })).toContain('power bank');
  expect(notes({ camera: 'usb' })).toContain('30 or 29.97 fps');
  expect(notes({ camera: 'usb' })).not.toMatch(/MS2109|HDR-CX405/);
  expect(notes({ camera: 'obs', node: 'mini' })).not.toMatch(/MS2109|HDR-CX405|Test the camera/);
  for (const node of ['mac', 'laptop']) {
    expect(notes({ node })).toMatch(/Windows and macOS.*experimental.*display-mirror checks.*physical hardware.*30 or 29\.97 fps/);
  }
});

test('focused keys, opt-in global shortcuts, Bluetooth, CEC and private phone pairing stay distinct', () => {
  for (const remotes of ['ir', 'wired_button', 'pedal', 'media', 'clicker']) {
    expect(notes({ remotes })).toContain('Room TV window in focus');
  }
  for (const remotes of ['ir', 'wired_button', 'pedal']) {
    expect(notes({ remotes })).toMatch(/while another window is in front.*Stage 2A-1.*F13 to F16/);
  }
  expect(notes({ remotes: 'ir' })).toMatch(/Flirc.*clear pouch/);
  expect(notes({ remotes: 'clicker' })).toMatch(/splash-resistant.*Bluetooth wake lag/);
  expect(notes({ remotes: 'cec' })).toContain('TV brands');
  expect(notes({ remotes: 'cec', display: 'desk' })).toContain('needs a connected TV');
  expect(notes({ remotes: 'phone' })).toContain('privately on local Wi-Fi');
  expect(notes({ remotes: 'phone' })).not.toContain('Room TV window in focus');
});
