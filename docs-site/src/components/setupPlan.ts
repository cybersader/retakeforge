import { assess, decode, encode, hasIR, type Inventory } from './inventory';
import { pool } from './equipment';

export type Price = [number, number];
export const priceDate = 'December 30, 2026';
type Part = { name: string; price: Price; art: string };
export const parts = {
  computer: { name: 'Refurbished mini PC', price: [80, 160], art: 'desktop' },
  web: { name: 'USB webcam', price: [70, 200], art: 'webcam' },
  tv: { name: 'TV with a locking cart', price: [290, 530], art: 'tv' },
  captured: { name: 'USB 3.0 HDMI capture adapter', price: [20, 130], art: 'capture' },
  small: { name: 'Mini HDMI to HDMI cable', price: [8, 20], art: 'lead' },
  tiny: { name: 'Micro HDMI to HDMI cable', price: [8, 20], art: 'lead' },
  power: { name: 'Continuous camera power supply', price: [20, 40], art: 'box' },
  receiver: { name: 'Flirc USB Gen 2 receiver', price: [25, 30], art: 'capture' },
  dp: { name: 'DisplayPort to HDMI cable', price: [10, 18], art: 'lead' },
  usbout: { name: 'USB-C video to HDMI adapter', price: [12, 25], art: 'lead' },
  vga: { name: 'Active HDMI to VGA adapter', price: [10, 20], art: 'lead' },
  dvi: { name: 'HDMI to DVI cable', price: [6, 20], art: 'lead' },
  converter: { name: 'SDI to USB capture kit', price: [90, 319], art: 'capture' },
  drive: { name: 'Storage drive for the thin client', price: [20, 45], art: 'desktop' },
  screen: { name: 'HDMI TV without a cart', price: [200, 380], art: 'tv' },
  sdi: { name: 'Pair of 3G-SDI converters', price: [150, 170], art: 'box' },
  coax: { name: '100 ft of 3G-SDI coax', price: [70, 100], art: 'lead' },
  irRemote: { name: 'Infrared remote', price: [8, 8], art: 'remote' },
} satisfies Record<string, Part>;
export type PartId = keyof typeof parts;
export function totalPrice(ids: PartId[]): Price {
  return ids.reduce<Price>(([lo, hi], id) => [lo + parts[id].price[0], hi + parts[id].price[1]], [0, 0]);
}
export function quote(s: Inventory, receiver: boolean) {
  const result = assess(s);
  const ids = [...result.missing];
  if (receiver && hasIR(s) && !s.extra.includes('receiver')) ids.push('receiver');
  return { ...result, ids, total: result.ready ? totalPrice(ids) : null };
}

type Choice = {
  id: string;
  name: string;
  short: string;
  detail: string;
  badge?: string;
  item?: string;
  price?: Price;
  // Only proposals have a stage. Available pilot gear counts toward Day 1.
  stage?: 2 | 3;
};

type Step = {
  key: string;
  title: string;
  question: string;
  hint: string;
  initial: string;
  choices: Choice[];
};

export const steps: Step[] = [
  {
    key: 'venue', title: 'Venue', initial: 'pool',
    question: 'Where will you watch replays?',
    hint: 'Start with a suggested setup. Change any part, or jump straight to the blueprint.',
    choices: [
      { id: 'pool', name: 'Indoor pool deck or wet area', short: 'Indoor pool',
        detail: 'Keep power and electronics dry. Choose controls for wet hands.' },
      { id: 'outdoor', name: 'Outdoor or sunlit pool / field', short: 'Outdoor',
        detail: 'Plan for glare, weather and a dry place for the recorder.' },
      { id: 'gym', name: 'Gym, studio or indoor training', short: 'Gym',
        detail: 'Show each attempt on a shared screen without stopping practice.' },
      { id: 'desk', name: 'Creator desk or home studio', short: 'Home studio',
        detail: 'Check a take on your own screen while the camera keeps running.' },
    ],
  },
  {
    key: 'node', title: 'Core Node', initial: 'mini',
    question: 'Which computer will run Replay?',
    hint: 'The Core Node captures, buffers and saves video locally. Use Smart TVs as screens only: USB and storage support vary. Skip Raspberry Pi 5 for recording: it lacks hardware H.264 encoding and decoding.',
    choices: [
      { id: 'laptop', name: 'Existing laptop', short: 'Laptop', item: 'Your laptop on AC power with sleep disabled', price: [0, 0],
        detail: 'Try your own hardware first. Linux is the pilot target. Windows and macOS capture still need physical hardware testing.' },
      { id: 'mini', name: 'Dedicated Intel N100 or N150 mini-PC', short: 'Mini-PC', badge: 'Recommended',
        item: 'Linux mini-PC with 16 GB RAM, 500 GB SSD, USB 3.0 and dual HDMI', price: [140, 250],
        detail: 'Leave the station connected. Two HDMI outputs let you separate a desk screen from the TV.' },
      { id: 'micro', name: 'Refurbished enterprise micro-PC', short: 'Refurb micro-PC', badge: 'Best value',
        item: 'Refurbished Intel Core micro-PC with SSD and power supply', price: parts.computer.price,
        detail: 'Look for a ThinkCentre Tiny, OptiPlex Micro or EliteDesk Mini with an 8th to 10th generation Intel Core processor.' },
      { id: 'mac', name: 'Apple Mac mini (M-series)', short: 'Mac mini', badge: 'Experimental capture',
        item: 'Apple Mac mini (M-series, 16 GB RAM recommended)', price: [350, 599],
        detail: 'Quiet studio option. Direct Capture can try hardware encoding on macOS, but physical testing is pending.' },
      { id: 'unsure', name: 'Not sure yet', short: 'Starter mini-PC', item: 'Starter Linux mini-PC with SSD, USB 3.0 and HDMI', price: [140, 250],
        detail: 'Budget for a new mini-PC. Try a borrowed Linux computer before you buy.' },
    ],
  },
  {
    key: 'camera', title: 'Camera', initial: 'hdmi',
    question: 'How far is the camera from the Core Node?',
    hint: 'Measure the cable path, not the distance to the action. Both HDMI routes assume you own a camera that outputs video without menus or icons.',
    choices: [
      { id: 'hdmi', name: 'Clean-HDMI camcorder + USB 3.0 capture, under 25 ft', short: 'HDMI to USB',
        item: 'USB 3.0 HDMI capture adapter for your camcorder', price: parts.captured.price,
        detail: 'Use a short HDMI cable and a true USB 3.0 adapter. Avoid MS2109 USB 2.0 sticks.' },
      { id: 'hdmi_sdi', name: 'Clean-HDMI camcorder + 3G-SDI coax, 30 to 150 ft', short: 'HDMI via 3G-SDI',
        item: 'Two Blackmagic Micro Converters (HDMI to 3G-SDI and back), coax and USB 3.0 capture', price: totalPrice(['captured','sdi','coax']),
        detail: 'Rugged locking connectors for long pool deck or gym runs. Convert back to HDMI at the Core Node.' },
      { id: 'usb', name: 'USB 3.0 webcam or manual varifocal UVC camera, under 15 ft', short: 'USB camera',
        item: 'USB 3.0 webcam or manual varifocal UVC camera', price: parts.web.price,
        detail: 'Plug in directly without a capture card. Choose an adjustable lens to frame distant action.' },
      { id: 'obs', name: 'Existing OBS rig over RTMP', short: 'OBS over RTMP', item: 'Your existing OBS rig and camera', price: [0, 0],
        detail: 'Send a local stream from OBS if it already handles your camera or capture card.' },
    ],
  },
  {
    key: 'display', title: 'TV Display', initial: 'tv',
    question: 'How many screens need the same replay?',
    hint: 'Start with one wired screen. A splitter copies the public picture to several TVs. Independent Look-Back on each TV is still planned.',
    choices: [
      { id: 'tv', name: '1 Dumb HDMI TV you already own', short: 'HDMI TV', badge: 'Recommended',
        item: 'Your TV and HDMI cable', price: [0, 0],
        detail: 'Even a smart TV works offline as a simple HDMI screen. Try Game or PC mode.' },
      { id: 'tv_cart', name: 'Buy a 50" to 65" budget HDMI TV + locking rolling cart', short: 'TV on cart',
        item: '50" to 65" indoor TV and cart with locking casters', price: parts.tv.price,
        detail: 'For indoor pools, lock the wheels during practice and roll the TV into dry storage afterward.' },
      { id: 'tv_bright', name: 'Outdoor / high-brightness TV or closed-front enclosure', short: 'Outdoor TV or enclosure',
        item: 'High-brightness outdoor TV or closed-front enclosure for your TV', price: [900, 2000],
        detail: 'Budget for one, not both. An enclosure protects an existing screen but does not make it brighter.' },
      { id: 'mirrored', name: '2 to 4 mirrored TVs via powered HDMI splitter', short: 'HDMI splitter', badge: 'Day 1 multi-TV',
        item: 'Powered 1x2 or 1x4 HDMI splitter with EDID switch and cables for your TVs', price: [40, 210],
        detail: 'One public feed, no extra Core Node CPU or network load. All screens rewind together.' },
      { id: 'satellite', name: '2+ independent TVs via LAN TV Satellite', short: 'LAN TV Satellite', stage: 3,
        item: 'Future TV Satellite player per extra TV',
        detail: 'Independent playback over the local network is disabled pending local TLS. Use a splitter for a shared picture today.' },
      { id: 'desk', name: 'Laptop or desk screen only', short: 'Desk screen', item: 'Your laptop screen or monitor', price: [0, 0],
        detail: 'Watch in a window. No shared TV or local network needed.' },
    ],
  },
  {
    key: 'remotes', title: 'Remotes', initial: 'none',
    question: 'How will you control replay?',
    hint: 'Live Delay plays hands-free. Look-Back is temporary and returns automatically without Save. Choose one or more controls, or skip the remote.',
    choices: [
      { id: 'none', name: 'Hands-free Live Delay only', short: 'Hands-free', item: 'No remote needed', price: [0, 0],
        detail: 'Set a delay and watch. Watching alone never saves a clip.' },
      { id: 'ir', name: 'Flirc USB Gen 2 + $8 IR remote', short: 'Flirc IR', badge: 'Day 1',
        item: 'Flirc USB Gen 2 receiver ($25) and IR remote ($8)', price: [33, 33],
        detail: 'Program once for driverless use. Map F13 to F16 for unfocused control. Use a clear pouch on wet decks.' },
      { id: 'wired_button', name: 'Wired IP67 poolside Save button + dry USB encoder', short: 'IP67 Save button', badge: 'Day 1',
        item: 'IP67 momentary button, sealed box, low-voltage cable and dry USB keyboard encoder', price: [25, 55],
        detail: 'Most reliable wet-deck choice: no batteries or wake delay. Keep the encoder dry and map Save to F13.' },
      { id: 'media', name: '2.4 GHz USB media remote', short: 'Media remote', badge: 'Day 1',
        item: '2.4 GHz media remote with USB receiver', price: [12, 30],
        detail: 'Use playback buttons and a direction pad. Check the keys in the Key Tester.' },
      { id: 'clicker', name: 'Splash-tolerant Bluetooth media button', short: 'Bluetooth button', badge: 'Day 1',
        item: 'Bluetooth media button with a Replay-compatible key', price: [15, 45],
        detail: 'Splash only, not for immersion. Test for wake lag and confirm the button actually sends a Save key.' },
      { id: 'pedal', name: 'Onboard-memory USB foot pedal', short: 'USB foot pedal', badge: 'Day 1',
        item: 'Programmable USB foot pedal with onboard memory', price: [20, 60],
        detail: 'Hands-free Save or playback for gyms and studios. Dry floors only.' },
      { id: 'cec', name: 'TV remote over HDMI-CEC', short: 'HDMI-CEC', stage: 2,
        item: 'TV remote with built-in CEC or optional USB adapter', price: [0, 55],
        detail: 'Planned support for sending button presses back over the HDMI cable.' },
      { id: 'phone', name: 'Phone Remote (local web app)', short: 'Phone Remote', badge: 'Day 1',
        item: 'Your phone and local Wi-Fi', price: [0, 0],
        detail: 'Pair the local web app over Wi-Fi for playback controls and Save confirmations.' },
    ],
  },
];

const usd = new Intl.NumberFormat('en-US', { style: 'currency', currency: 'USD', maximumFractionDigits: 0 });

export function dollars([min, max]: Price) {
  return min === max ? usd.format(min) : `${usd.format(min)} to ${usd.format(max)}`;
}

// Keep checked equipment in the plan when the venue, cable run or controls change.
export function guideQuery(s: Inventory, receiver = false) {
  return new URLSearchParams({
    inventory: encode(s),
    venue: steps[0].initial,
    node: 'reuse',
    camera: 'reuse',
    display: 'reuse',
    remotes: receiver ? 'ir' : 'none',
  });
}
function withInventory(s: Inventory, result: ReturnType<typeof assess>): Step[] {
  const reuse = (title: string, detail: string): Choice => ({
    id: 'reuse',
    short: title,
    name: title,
    detail,
  });
  const [camera, node, screen] = result.route;
  const owned = (id: string) => s.extra.includes(id);
  const long: PartId[] = owned('g37') ? ['sdi'] : ['sdi', 'coax'];
  const remoteIds: Record<string, string> = {
    media: 'g46',
    pedal: 'g48',
    wired_button: 'g51',
    clicker: 'g52',
  };
  const remotes = steps[4].choices.map((r): Choice => {
    if (r.id === 'ir' && (hasIR(s) || owned('receiver'))) {
      const id = owned('receiver') ? 'irRemote' : 'receiver';
      if (hasIR(s) && owned('receiver'))
        return {
          ...r,
          name: 'Your infrared remote and receiver',
          item: 'Your infrared remote and receiver',
          price: [0, 0],
        };
      return { ...r, name: parts[id].name, item: parts[id].name, price: parts[id].price };
    }
    return owned(remoteIds[r.id]) ? { ...r, item: `Already owned: ${r.name}`, price: [0, 0] } : r;
  });
  const runs = [
    reuse(
      camera,
      result.hdmi
        ? 'Use a short HDMI cable to the capture adapter.'
        : 'Keep the camera close to the computer and try the actual cable.',
    ),
  ];
  if (result.hdmi)
    runs.push({
      ...steps[2].choices[1],
      item: long.map((id) => parts[id].name).join(' and '),
      price: totalPrice(long),
      detail:
        'This adds the converters and any missing coax to the short cable and capture parts. Check converter power at both ends.',
    });
  return [
    steps[0],
    {
      ...steps[1],
      initial: 'reuse',
      choices: [
        reuse(
          node,
          'Connect to wall power in a dry place. Turn off automatic sleep and keep the vents clear.',
        ),
      ],
    },
    {
      ...steps[2],
      initial: 'reuse',
      hint: 'Measure the cable path. Keep the short run for your first test.',
      choices: runs,
    },
    {
      ...steps[3],
      initial: 'reuse',
      question: 'Where will the picture go?',
      hint: 'Use Extend so private windows stay off the shared screen.',
      choices: [reuse(screen, 'Try the screen from the position where athletes will watch.')],
    },
    { ...steps[4], choices: remotes },
  ];
}

// Resolve only known choices. Never copy arbitrary query strings into a buyer link.
export function plan(params: URLSearchParams) {
  const inventory = decode(params.get('inventory') ?? '');
  const result = inventory && assess(inventory);
  const activeSteps = inventory && result ? withInventory(inventory, result) : steps;
  const keys = new Set([...steps.map((s) => s.key), 'view', 'step', 'inventory']);
  let allParamsValid = [...params.keys()].every((k) => keys.has(k) && params.getAll(k).length === 1);
  if (params.has('view') && (params.get('view') !== 'blueprint' || params.has('step')))
    allParamsValid = false;
  if (params.has('step') && !/^[1-5]$/.test(params.get('step')!)) allParamsValid = false;
  const [venue, node, camera, display, ...remotes] = activeSteps.flatMap((step) => {
    const raw = params.get(step.key);
    const ids = raw ? raw.split(',').filter(Boolean) : [];
    if (step.key !== 'remotes' && ids.length !== 1) allParamsValid = false;
    if (
      inventory &&
      (ids.join(',') !== raw || new Set(ids).size !== ids.length || (ids.length > 1 && ids.includes('none')))
    )
      allParamsValid = false;
    const validIds = new Set(step.choices.map((c) => c.id));
    if (!ids.length || ids.some((id) => !validIds.has(id))) allParamsValid = false;
    const selected = step.choices.filter((c) => ids.includes(c.id) && c.id !== 'none');
    if (!selected.length) return [step.choices.find((c) => c.id === step.initial)!];
    return step.key === 'remotes' ? selected : [selected[0]];
  });
  const expectsInventory = params.has('inventory') || [...params.values()].includes('reuse');
  const invalidInventory = expectsInventory && (!inventory || !allParamsValid);
  const gear: Choice[] = result
    ? [
        ...result.missing.map((id) => ({
          id,
          short: parts[id].name,
          name: parts[id].name,
          item: parts[id].name,
          detail: '',
          price: parts[id].price,
        })),
        ...(camera.id === 'hdmi_sdi' ? [camera] : []),
        ...remotes,
      ]
    : [node, camera, display, ...remotes];
  const query = new URLSearchParams({
    venue: venue.id,
    node: node.id,
    camera: camera.id,
    display: display.id,
    remotes: remotes.map((r) => r.id).join(','),
  });
  if (inventory && !invalidInventory) query.set('inventory', encode(inventory));
  const validShared = !invalidInventory && allParamsValid && params.get('view') === 'blueprint';
  const route = [
    result && camera.id === 'hdmi_sdi' ? `${result.route[0]} via 3G-SDI` : camera.short,
    node.short,
    display.short,
  ];
  const controls = remotes.map((r) => r.short).join(', ');
  const total = (items: Choice[]) =>
    dollars(
      items.reduce<Price>(
        ([min, max], item) => [min + (item.price?.[0] ?? 0), max + (item.price?.[1] ?? 0)],
        [0, 0],
      ),
    );
  const pending = invalidInventory || result?.ready === false;
  const dayOne = pending ? 'Check equipment first' : total(gear.filter((item) => !item.stage));
  const estimate = pending ? 'Check equipment first' : total(gear);
  if (pending) gear.length = 0;
  const satellite = display.id === 'satellite';
  const has = (id: string) => remotes.some((remote) => remote.id === id);
  const wet = venue.id === 'pool' || venue.id === 'outdoor';

  // Show mismatches at the choice itself as well as on the shared checklist.
  const cautions = new Map<string, string>();
  if (wet && has('pedal')) {
    cautions.set(
      'pedal',
      'Wet-deck hazard: never use a USB foot pedal on a wet surface. Choose an IP67 button with a dry-side encoder instead.',
    );
  }
  if (venue.id === 'outdoor' && (display.id === 'tv' || display.id === 'tv_cart')) {
    cautions.set(
      display.id,
      'Glare: standard indoor TVs wash out in direct sunlight. Find full shade or choose a high-brightness outdoor TV. Keep indoor gear dry.',
    );
  }
  const notes = [...cautions.values()];
  if (result) {
    notes.push(
      result.next,
      ...result.hold.slice(1),
      ...result.loan,
      ...result.owned.map((item) =>
        `${item.name}: ${item.verdict}. ${result.hold.includes(item.note) ? '' : item.note}`.trim(),
      ),
    );
    notes.push('Keep the computer on wall power in a dry place and turn off automatic sleep.');
    if (venue.id === 'outdoor')
      notes.push(
        'Check shade and weather protection before using an indoor screen outside. This estimate assumes a dry, sheltered spot.',
      );
    if (venue.id === 'pool') notes.push(pool);
  }
  if (wet) {
    notes.push(
      'Use tested GFCI protection. At pools, have the venue electrician verify outlet placement and local requirements (US: NEC Article 680). Keep AC cords, receivers and the Core Node dry and out of walkways.',
    );
    notes.push(
      'Move electronics to dry storage after use. Chloramines in indoor pool air corrode ports and fans (ASHRAE indoor pool guidance).',
    );
    if (camera.id === 'hdmi_sdi')
      notes.push(
        'Use a compatible power bank for the camera-side SDI converter rather than running AC onto a wet deck.',
      );
  } else if (venue.id === 'gym') {
    notes.push(
      'Secure cables away from the training area. Set the delay long enough to reach the screen after an attempt.',
    );
  } else {
    notes.push(
      display.id === 'desk'
        ? 'Start in a desk window. Check that the camera and your other studio software can run together.'
        : 'Check that the camera and your other studio software can run alongside the wired HDMI display.',
    );
  }

  if (node.id === 'mac' || node.id === 'laptop') {
    notes.push(
      'Windows and macOS Direct Capture are experimental. Hardware encoding and display-mirror checks are in place, but both still need testing on physical hardware. Saving, reviewing, and exporting copies of clips have passed automated tests on both, but nobody has tried them on a physical Windows PC or Mac yet. Domain Packs work on Linux only for now.',
    );
  }
  if (node.id === 'micro' && display.id !== 'desk') {
    notes.push(
      'Check the rear ports and power supply. Allow about $10 extra for a DisplayPort-to-HDMI adapter if needed.',
    );
  }
  if (result?.hdmi || camera.id === 'hdmi' || camera.id === 'hdmi_sdi') {
    notes.push(
      'Check for clean HDMI without icons. Avoid the Sony HDR-CX405 for this route: status overlays can spoil the feed.',
    );
    notes.push(
      'For budget capture, verify MS2130 USB 3.0. Avoid MS2109 USB 2.0 sticks that compress 1080p video.',
    );
  }
  if (camera.id !== 'obs') {
    notes.push(
      'Direct Capture accepts 30 or 29.97 fps, not 60 fps. Press the name of the camera on the start screen and run “Test the camera” with the actual USB device before relying on it.',
    );
  } else if (node.id === 'mac' || node.id === 'laptop') {
    notes.push('If you switch from OBS to Direct Capture, choose a camera mode with 30 or 29.97 fps.');
  }
  notes.push('Test capture and delay on your own hardware. Physical HDMI timing is not yet qualified.');

  if (display.id === 'mirrored') {
    notes.push(
      'Split only the public Room TV output. Set the splitter EDID DIP switch to 1080p60 for mixed displays and use Game or PC mode on every TV. All TVs rewind together.',
    );
  }
  if (satellite) {
    notes.push(
      'The Core Node has the Stage 3 TV Satellite contract (/api/tv/v1, Slice 1), but it stays disabled until local TLS arrives in Slice 2. Player costs are excluded. Use a powered HDMI splitter for shared playback today.',
    );
  }
  if (display.id !== 'desk') {
    notes.push(
      'Use Extended displays, never mirroring the private desktop. Verify every Room TV shows only public playback before opening the Private Library. If unsure, disconnect the TVs first.',
    );
  } else if (node.id === 'laptop') {
    notes.push(
      'If you later connect a shared TV to this laptop, switch to Extended displays (never mirroring) before opening the Private Library.',
    );
  }

  const programmable = has('ir') || has('wired_button') || has('pedal');
  if (programmable || has('media') || has('clicker')) {
    notes.push(
      'By default, keep the Room TV window in focus. Otherwise keys may go to another app. Test each button before practice.',
    );
  }
  if (programmable) {
    notes.push(
      'For dual screens, turn on “Use the remote while another window is in front” in the settings (Stage 2A-1). Map F13 to F16 to Save, play/pause, rewind 10 seconds and cycle speed, respectively. Verify shortcut registration on your OS.',
    );
  }
  if (has('ir'))
    notes.push(
      'Give Flirc a clear line of sight. Sunlight can reduce IR range. A clear pouch helps with splashes but does not waterproof the remote.',
    );
  if (has('clicker'))
    notes.push(
      'Check the water rating: splash-resistant is not waterproof. Bluetooth wake lag can cost the first press after sleep. Test Save after an idle period.',
    );
  if (has('cec'))
    notes.push(
      display.id === 'desk'
        ? 'HDMI-CEC needs a connected TV. Leave the adapter off the shopping list until you add one.'
        : 'TV brands forward different HDMI-CEC keys. Check the wired TV and computer before budgeting for a USB adapter. Do not rely on it over Wi-Fi.',
    );
  if (has('phone'))
    notes.push(
      'Pair the phone privately on local Wi-Fi. It controls the shared picture without streaming HD video to the phone.',
    );
  return {
    venue,
    gear,
    route,
    controls,
    dayOne,
    estimate,
    satellite,
    notes,
    cautions,
    query,
    validShared,
    invalidInventory,
    inventory,
    activeSteps,
  };
}
