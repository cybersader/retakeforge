import { expect, test } from 'bun:test';
import { startGuide } from '../src/components/equipmentGuide';
import { readFileSync, existsSync } from 'node:fs';
import { equipment, kinds, pages, groups, plugs, sources } from '../src/components/equipment';
import { decode, encode, wireChoices, extras, assess } from '../src/components/inventory';
import { dollars, guideQuery, parts, plan, quote, totalPrice } from '../src/components/setupPlan';

const school = 'v1~g17~laptop~hdmi~c0:mini:unknown:0,c9:yellow:unknown:0~g27~small,g34~dead,g43';
const cases = [
  ['empty cupboard', 'v1~none~laptop~~none~none~none~none', [440, 890]],
  ['phone and TV', 'v1~none~laptop~~c5::unknown:0~g27~none~none', [150, 360]],
  ['Intel Mac and MiniDV', 'v1~g20~laptop~~c9:yellow:unknown:0~none~none~none', null],
  ['Chromebook and camcorder', 'v1~g21~laptop~~c0:mini:unknown:0~g27~small,g34~none', [100, 290]],
  ['gym projector', 'v1~linux~desktop~hdmi~c1:usb:unknown:0~g29~g34~none', [0, 0]],
  ['unknown answers', 'v1~unknown~laptop~~unknown~unknown~unknown~unknown', null],
  ['two school cameras', school, [20, 130]],
  ['older desktop', 'v1~g16~desktop~dp~c2:usb:unknown:0~g27~none~none', [10, 18]],
  ['photo camera', 'v1~g17~laptop~hdmi~c4:micro:unknown:0~g27~g34~none', [48, 190]],
  ['network camera', 'v1~g14~desktop~hdmi~c14:net:unknown:0~g30~g34~none', [80, 220]],
  ['failed TV check', school.replace('mini:unknown', 'mini:fail'), null],
  ['capture adapter already owned', school.replace('small,', 'captured,small,'), [0, 0]],
  ['two separate HDMI cables', school.replace(':mini', ':hdmi').replace('small', 'fullcam'), [20, 130]],
  ['cart already owned', 'v1~none~laptop~~none~none~none~g53', [350, 740]],
];
// Capture the same initial HTML that the browser gets when opening a saved inventory.
function renderedPlan(inventory) {
  const url = new URL('https://example.invalid/replay/reuse/');
  url.searchParams.set('inventory', inventory);
  const main = { dataset: { setup: '/replay/setup/' }, addEventListener() {} };
  startGuide({ getElementById: (id) => (id === 'equipment-check' ? main : {}) }, url);
  return main.innerHTML;
}

for (const [scenario, raw, expected] of cases)
  test(`Planner and shared checklist: ${scenario}`, () => {
    const s = decode(raw);
    expect(encode(s)).toBe(raw);
    const q = quote(s, false);
    expect(q.total).toEqual(expected);
    const html = renderedPlan(raw);
    const items = [...html.matchAll(/data-part="([^"]+)".*?<strong>([^<]+)<\/strong>/g)];
    expect(items.map((m) => m[1])).toEqual(expected ? q.ids : []);
    for (const [, id, cost] of items) expect(cost).toBe(dollars(parts[id].price));
    const verdicts = [...html.matchAll(/data-kind="([^"]+)".*?<\/svg>([^<]+)<\/span>/g)];
    expect(verdicts.length).toBe(q.owned.length);
    for (const [, id, v] of verdicts) expect(v).toBe(kinds[id].verdict);
    if (expected)
      expect(html).toContain(`<span>Estimated parts</span><strong>${dollars(expected)}</strong>`);
    else expect(html).not.toContain('$');
    const params = guideQuery(s);
    params.set('venue', 'gym');
    const initial = plan(params);
    expect(initial.invalidInventory).toBe(false);
    const shared = plan(new URLSearchParams(`${initial.query}&view=blueprint`));
    expect(shared.validShared).toBe(true);
    expect(shared.query.get('inventory')).toBe(raw);
    expect(shared.dayOne).toBe(expected ? dollars(expected) : 'Check equipment first');
    expect(shared.estimate).toBe(shared.dayOne);
    if (!expected) expect(shared.gear).toEqual([]);
    for (const id of q.ids) expect(parts[id]).toBeDefined();
    for (const item of q.owned) expect(item.verdict).toBe(kinds[item.rule].verdict);
  });

test('Reusing equipment changes only the cost of missing parts', () => {
  const s = decode(school),
    params = guideQuery(s, true);
  expect(plan(params).dayOne).toBe(dollars(quote(s, true).total));
  params.set('camera', 'hdmi_sdi');
  expect(plan(params).dayOne).toBe(dollars(totalPrice(['captured', 'sdi', 'coax', 'receiver'])));
  s.wires.push('captured');
  s.extra.push('receiver', 'g37', 'g48');
  params.set('inventory', encode(s));
  params.set('remotes', 'ir,pedal');
  expect(plan(params).dayOne).toBe(dollars(parts.sdi.price));
  expect(plan(params).cautions.has('pedal')).toBe(true);
});

test('Untrusted links cannot set costs, verdicts, incompatible cables or a default purchase', () => {
  const q = guideQuery(decode(school));
  q.set('view', 'blueprint');
  const stripped = new URLSearchParams(q);
  stripped.delete('inventory');
  expect(plan(stripped).invalidInventory).toBe(true);
  for (const raw of [
    '',
    school + '~10',
    school.replace('g17', '__proto__'),
    school.replace('g17', 'g27'),
    school.replace('dead', 'constructor'),
    school.replace('mini', 'usb'),
    school.replace('small', 'tiny'),
    school.replace('small', 'small,small'),
    school.replace('g27', 'g31'),
    school.replace('yellow:unknown', 'yellow:pass'),
    school.replace('unknown', '<script>'),
    school.replace('dead', 'g17'),
  ]) {
    const p = new URLSearchParams(q);
    p.set('inventory', raw);
    expect(plan(p).invalidInventory).toBe(true);
  }
  for (const extra of [
    '&total=0',
    '&view=blueprint',
    '&node=reuse',
    '&inventory=bad',
    '&step=1',
    '&verdict=use',
  ]) {
    const result = plan(new URLSearchParams(q + extra));
    expect(result.validShared).toBe(false);
    expect(result.gear).toEqual([]);
  }
  for (const [key, value] of [
    ['camera', 'usb'],
    ['node', 'mini'],
    ['display', 'desk'],
    ['remotes', 'none,ir'],
    ['venue', 'gym,pool'],
  ]) {
    const p = new URLSearchParams(q);
    p.set(key, value);
    expect(plan(p).invalidInventory).toBe(true);
  }
});

test('All guide choices resolve to local drawings, records and planner parts', () => {
  const art = readFileSync(new URL('../src/components/equipment.svg', import.meta.url), 'utf8');
  const choices = Object.values(pages).flatMap((p) => p[3]);
  for (const id of Object.keys(plugs)) expect(art).toContain(`id="p-${id}"`);
  for (const item of Object.values(kinds)) {
    expect(art).toContain(`id="${item.art}"`);
    for (const ref of item.sources) expect(sources[ref]).toMatch(/^https:\/\//);
  }
  for (const id of [...groups.flatMap((g) => g[1]), ...extras.map((e) => e[3])])
    expect(kinds[id]).toBeDefined();
  for (const [drawing, , , answer] of choices) {
    if (!drawing.startsWith('s:'))
      for (const key of drawing.split('+')) expect(art).toContain(`id="${key}"`);
    if (/^[cg]\d/.test(answer)) expect(kinds[answer.split(':')[0]]).toBeDefined();
  }
  for (const [, , , key] of choices.filter((o) => /^c\d/.test(o[3]))) {
    const [id, port = ''] = key.split(':');
    const state = decode(school);
    state.cams = [{ k: id, port, test: 'unknown' }];
    state.wires = [];
    state.wireState = 'none';
    for (const [drawing] of wireChoices(state))
      if (drawing.startsWith('wire:')) expect(plugs[drawing.slice(5)]).toBeDefined();
    for (const part of assess(state).missing) expect(parts[part]).toBeDefined();
  }
});

test('A tape camera never comes before another working camera', () => {
  const tapeFirst = school.replace(/(c0:[^,]+),(c9:[^~]+)/, '$2,$1');
  expect(tapeFirst).not.toBe(school);
  const result = assess(decode(tapeFirst));
  expect(result.c.k).toBe('c0');
  expect(result.ready).toBe(true);
  expect(quote(decode(tapeFirst)).total).toEqual([20, 130]);
});

test('Tape advice is conditional and always calls for a trial when enabled', () => {
  expect(equipment(false).c9.verdict).toBe('Spare or trial only');
  for (const key of ['c8', 'c9', 'c10'])
    expect(equipment(true)[key].note).toMatch(
      /Try it before you buy anything.*tape.*wall power.*demo mode.*JVC/,
    );
});

const built = new URL('../dist/replay/reuse/index.html', import.meta.url);
if (existsSync(built))
  test('The static guide renders every equipment verdict and every cable end from the catalog', () => {
    const html = readFileSync(built, 'utf8');
    const rows = [
      ...html.matchAll(/id="equipment-([a-zA-Z0-9]+)"[^>]*>\s*<dt>([^<]+): <strong>([^<]+)<\/strong>/g),
    ];
    expect(rows.length).toBe(Object.keys(kinds).length);
    for (const [, id, label, verdict] of rows) {
      expect(label).toBe(kinds[id].name);
      expect(verdict).toBe(kinds[id].verdict);
    }
    const ends = [...html.matchAll(/<use href="#p-([^"]+)"/g)].map((m) => m[1]);
    expect(new Set(ends)).toEqual(new Set(Object.keys(plugs)));
    for (const key of ends) expect(html).toContain(plugs[key][0]);
    // Local builds use localhost for the canonical and Open Graph URLs in <head>.
    expect(html.slice(html.indexOf('<body'))).not.toMatch(/file:\/\/|localhost:|\/home\//);
  });
