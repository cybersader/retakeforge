import { kinds as K, pages, groups, steps, checks as check, pool, plugs } from './equipment';
import {
  empty,
  decode,
  pcOK as computerOK,
  tvOK as screenOK,
  hasIR,
  working,
  best as chosen,
  smallCable,
  camTitle,
  cameraRule,
  wireChoices,
  extras,
  setScreen,
  maxCameras,
} from './inventory';
import { priceDate, dollars as price, parts, quote, guideQuery } from './setupPlan';

// All illustrations, wording and attributes come from local records. Only
// decoded answer IDs enter this view, never raw query text or quoted prices.
export function startGuide(document = window.document, location = window.location) {
  const main = document.getElementById('equipment-check'),
    live = document.getElementById('equipment-live');
  const setup = main.dataset.setup;
  const params = new URLSearchParams(location.search);
  const incoming = params.size === 1 ? decode(params.get('inventory') || '') : undefined;
  let s = incoming || empty(),
    page = incoming ? 'plan' : 'pc',
    stack = [],
    copy = '',
    receiver = false;
  const pcOK = () => computerOK(s),
    tvOK = () => screenOK(s),
    best = () => chosen(s),
    ir = () => hasIR(s);
  const own = (k) => s.wires.includes(k) || s.extra.includes(k),
    itemName = (k) => K[k]?.name || 'Check the model';
  const iconPaths = {
    cam: 'M3 6h12v12H3z M15 10l6-4v12l-6-4',
    tv: 'M2 4h20v13H2z M12 17v3 M7 20h10',
    node: 'M3 5h18v14H3z M3 12h18 M7 8.5h1 M7 15.5h1',
    back: 'M20 12H4M11 5l-7 7 7 7',
    next: 'M4 12h16m-7-7 7 7-7 7',
    check: 'M4 12l5 5L20 6',
    close: 'M5 5l14 14M5 19L19 5',
    plus: 'M12 4v16M4 12h16',
    ask: 'M9 8a3 3 0 1 1 5 2.25C12 12 12 12 12 14m0 3v.1M22 12A10 10 0 1 1 2 12a10 10 0 0 1 20 0',
    find: 'M17 10a7 7 0 1 1-14 0 7 7 0 1 1 14 0m-2 5 6 6',
    copy: 'M9 9h12v12H9zM5 16H3V3h13v2',
  };
  const ico = (k) =>
    `<svg class="ico" viewBox="0 0 24 24" aria-hidden="true"><path d="${iconPaths[k]}"/></svg>`;
  const pic = (k, cls = 'hw') =>
    `<svg class="${cls}" aria-hidden="true"><use href="#${k}" width="100%" height="100%"/></svg>`;
  const plug = (k) => pic('p-' + k, 'plug');
  const pair = (k) =>
    `<svg class="joined" aria-hidden="true" viewBox="0 0 288 148"><path d="M116 72C143 105 100 121 151 128S273 138 257 84" fill="none" stroke="var(--body)" stroke-width="10" stroke-linecap="round"/><use href="#p-${k}" width="152" height="92"/><use href="#p-hdmi" x="136" width="152" height="92"/></svg>`;
  const btn = (key, text, style = '', extra = '') =>
    `<button type="button" data-go="${key}" class="${style}" ${extra}>${text}</button>`;
  const mark = `<span class="mark">${ico('check')}</span>`;
  const sockets = {
    hdmi: 'M-7 -2.25H7V.6L5.8 1.5V2.25H-5.8V1.5L-7 .6Z',
    mini: 'M-5.2 -1.24H5.2V.2L4.2 1.24H-4.2L-5.2 .2Z',
    micro: 'M-3.2 -1.4H3.2V.4L2.5 .8V1.4H-2.5V.8L-3.2 .4Z',
    dp: 'M-8 -2.4H8V1L6.6 2.4H-8Z',
    usbc: 'M-2.9 -1.3H2.9A1.3 1.3 0 0 1 2.9 1.3H-2.9A1.3 1.3 0 0 1-2.9 -1.3Z',
    net: 'M-6 -4H6V4H2V5.5H-2V4H-6Z',
    vga: 'M-8 -4H8L7 4H-7Z',
  };
  function socket(k) {
    let shape = sockets[k],
      w = { hdmi: 10.8, mini: 7.8, micro: 4.7, dp: 12.7, usbc: 5 }[k];
    let hole = shape
      ? `<path d="${shape}" fill="#111827" stroke="#fff" stroke-width=".48"/>${w ? `<path d="M${-w / 2} -.1h${w}" stroke="#d1d5db" stroke-width=".55"/>` : k === 'net' ? Array.from({ length: 8 }, (_, n) => `<path d="M${n * 1.23 - 4.3} -3v3" stroke="#fbbf24" stroke-width=".5"/>`).join('') : Array.from({ length: 15 }, (_, n) => `<circle cx="${((n % 5) - 2) * 2.4}" cy="${(Math.floor(n / 5) - 1) * 2.35}" r=".65" fill="#e5e7eb"/>`).join('')}`
      : k === 'other'
        ? '<text y="4" font-size="12" text-anchor="middle" fill="#374151">?</text>'
        : `<circle r="${k === 'bnc' ? 7 : k === 'av' ? 2.5 : 4.25}" fill="${k === 'yellow' ? '#facc15' : '#d1d5db'}" stroke="#374151" stroke-width=".6"/><circle r="${k === 'bnc' ? 4.7 : 1.7}" fill="#172033"/>${k === 'bnc' ? '<circle r="1.4" fill="#e5e7eb"/><path d="M-8 0h2M6 0h2" stroke="#172033" stroke-width="2"/>' : ''}`;
    return `<svg class="socket" viewBox="0 0 136 65" aria-hidden="true"><g transform="translate(29 32) scale(3)"><circle r="8.95" stroke="#4b5563" stroke-width=".46" fill="#e5e7eb"/><circle r="7.85" fill="none" stroke="#9ca3af" stroke-width=".55" stroke-dasharray=".3 .45"/><path d="M-4.3 4.5L-1.6 2.2Q-4.3 2.5-3.9 .3L-4.9 -.1L-3.6 -1.8Q-3.6 -6.5 1 -5.6Q5.2 -5.1 3.1 .1L2 2.7L4.2 5Z" fill="#9ca3af" stroke="#6b7280" stroke-width=".35"/></g><rect x="61" y="3" width="73" height="58" rx="7" fill="#9ca3af" stroke="#374151" stroke-width="1.6"/><rect x="65" y="7" width="65" height="50" rx="4" fill="#d1d5db"/><path d="M68 10H125" stroke="#e5e7eb" stroke-width="2"/><g transform="translate(97.5 32) scale(3)">${hole}</g></svg>`;
  }
  const picFor = (x) =>
    x.startsWith('s:')
      ? socket(x.slice(2))
      : x.startsWith('wire:')
        ? pair(x.slice(5))
        : x.includes('+')
          ? `<span class="together">${x
              .split('+')
              .map((k) => pic(k))
              .join('')}</span>`
          : pic(x);
  const stageIndex = () => pages[page]?.[0] ?? { cameras: 1, wires: 3, extra: 4 }[page] ?? -1;
  function stage(i = -1) {
    let c = best(),
      usable = working(c),
      cap = !!smallCable(c) && usable,
      art = (c && K[c.k]?.art) || 'cam',
      pc = s.body === 'desktop' ? 'desktop' : 'laptop',
      screen = K[s.screen]?.art || 'tv';
    const showPlan = i < 0 && page === 'plan',
      substitute = showPlan && !usable && (s.camState === 'none' || (c && c.test !== 'fail')),
      newPC =
        showPlan &&
        !pcOK() &&
        ['none', 'owned'].includes(s.pc === 'none' ? 'none' : K[s.pc] ? 'owned' : 'unknown');
    if (substitute) art = 'webcam';
    if (newPC) pc = 'desktop';
    if (showPlan && s.screen === 'g28') screen = 'tv';
    const part = (k, x, y, w, h, yes, on) =>
      `<g class="${yes || on ? '' : 'muted'}"><use href="#${k}" x="${x}" y="${y}" width="${w}" height="${h}"/></g>`;
    const tag = (x, y, ok, on) =>
      `<g transform="translate(${x} ${y})"><circle r="13" fill="${on ? 'var(--warm)' : 'var(--surface)'}" stroke="${on ? 'var(--warm)' : ok ? 'var(--ok)' : 'var(--off)'}" stroke-width="2.2"/><path d="${on ? 'M-5 0H5M0 -5V5' : ok ? 'M-6 0l4 4 8-9' : 'M-4 -3a4 4 0 1 1 6 3q-2 1-2 3m0 4v.1'}" stroke="${on ? 'var(--on)' : ok ? 'var(--ok)' : 'var(--sub)'}" fill="none" stroke-width="2.9" stroke-linecap="round" stroke-linejoin="round"/></g>`;
    const wire = (d, on) =>
      `<path d="${d}" stroke="${on ? 'var(--body)' : 'var(--off)'}" stroke-width="4.5" stroke-linecap="round" fill="none" ${on ? '' : 'stroke-dasharray="5 9"'}/>`;
    const alt = showPlan
      ? quote(s, receiver).route.join(', ')
      : [
          c ? camTitle(c) : 'Camera to find',
          pcOK() ? itemName(s.pc) : 'Computer to check',
          tvOK() ? itemName(s.screen) : 'Screen to check',
        ].join(', ');
    return `<figure class="stage"><svg role="img" aria-label="${alt}" class="wiring" viewBox="0 0 536 183"><path d="M2 164H534" stroke="var(--line)" stroke-width="2"/><g opacity="${c || i === 1 ? 1 : 0.28}" stroke="var(--body)" stroke-width="4.4" stroke-linecap="round"><path d="M53 88L22 162M53 88L82 162M53 88V162"/><path d="M41 107H65"/></g>${cap ? wire('M12 63Q-4 127 34 133Q58 138 94 134', usable && own(smallCable(c))) + wire('M149 134Q165 135 182 148', own('captured') && pcOK()) + part('capture', 83, 110, 77, 51, own('captured'), i === 3) : wire('M25 63Q-4 127 34 133Q111 135 205 138', usable && pcOK() && c.port === 'usb')}${wire('M296 138C365 185 369 72 413 75', pcOK() && tvOK() && (own('g34') || own('g36') || own('outAdapter')))}${part(art, 0, 11, 128, 88, c && !substitute, i === 1)}${part(pc, 175, 57, 166, 110, pcOK(), i === 0)}${part(screen, 359, 17, 174, 116, tvOK(), i === 2)}${tag(110, 30, usable, i === 1)}${tag(321, 68, pcOK(), i === 0)}${tag(512, 26, tvOK(), i === 2)}${cap && !own('captured') ? tag(139, 120, false, i === 3) : ''}${own('g43') ? part('remote', 398, 115, 85, 60, true, false) : ''}</svg></figure>`;
  }
  const head = () =>
    `<div class="headrow">${btn('back', ico('back') + 'Back', 'back')}${page === 'wires' ? btn('atlas', ico('find') + 'Compare plugs', 'tool') : ''}</div>`;
  const unknown = () => btn('unknown', 'I do not know', 'unknown');
  function row([icon, label, hint, key], multi = false, active = false) {
    return btn(
      (multi ? 'toggle:' : 'answer:') + key,
      `<span class="pic">${picFor(icon)}</span><span class="label">${label}${hint ? `<small>${hint}</small>` : ''}</span>${multi ? mark : ico('next')}`,
      'choice',
      multi ? `aria-pressed="${active}"` : '',
    );
  }
  function frame(title, sub, body) {
    let i = stageIndex(),
      socketPage = page === 'sockets' || page === 'photoSocket';
    return (
      head() +
      `<div class="track" aria-hidden="true">${steps.map((_, j) => `<span class="${j <= i ? 'visited' : ''}"></span>`).join('')}</div><div class="two"><aside class="left ${socketPage ? 'closeup' : ''}">${socketPage ? `<svg class="flap" viewBox="0 0 420 145" role="img" aria-label="The side opening is under the flap behind the screen. The circle enlarges the socket."><use href="#flap" width="420" height="145"/></svg><div class="onlywide">${stage(i)}</div>` : stage(i)}<p class="under onlywide">${i === 1 && !socketPage ? 'A live TV picture without icons is the first check for a camcorder.' : ['The computer takes the camera picture and sends the delayed replay to the screen.', 'Check the marking as well as the shape. The coin and socket are enlarged together.', 'One wired screen works without a phone or internet.', 'The camera sends video into the computer. The screen takes video out.', 'Live Delay plays hands free. Watching does not save a clip.'][i]}</p></aside><section><div class="cap">${ico(['node', 'cam', 'tv', 'find', 'node'][i])}${steps[i]}, ${i + 1} of 5</div><h2 tabindex="-1">${title}</h2><p class="hint">${sub}</p>${page === 'screen' ? `<p class="safety">${pool}</p>` : ''}${body}</section></div>`
    );
  }
  function question() {
    let [i, title, sub, opts] = pages[page],
      none = { pc: 'No computer', screen: 'No screen', camera: 'No camera' }[page];
    return frame(
      title,
      sub,
      `<div class="answers">${opts.map((r) => row(r)).join('')}</div><div class="foot">${unknown()}${none ? btn('none', none, 'tool') : btn('unknown', 'None of these', 'tool')}</div>${page === 'camera' ? btn('unknown', 'None of these match', 'tool') : ''}`,
    );
  }
  function cameraList() {
    return frame(
      'Which cameras did you find?',
      'Keep each camera on the list, even if you only want one for practice.',
      `<div class="answers">${s.cams.map((c, i) => `<div class="line camline">${pic(K[c.k]?.art || 'cam')}<div><b>${camTitle(c)}</b><small>${cameraRule(c).verdict || 'Check the model'}</small>${working(c) && s.cams.filter(working).length > 1 ? (c === best() ? '<strong class="chosen">In this plan</strong>' : btn('prefer:' + i, 'Use for this plan', 'tool')) : ''}</div>${btn('remove:' + i, 'Remove', 'tool', `aria-label="Remove ${camTitle(c)}"`)}</div>`).join('')}</div><div class="foot">${s.cams.length < maxCameras ? btn('another', ico('plus') + 'Another camera', 'tool') : ''}${btn('screen', 'Continue' + ico('next'), 'primary')}</div>${unknown()}`,
    );
  }
  function bulk() {
    let wires = page === 'wires',
      keys = wires ? s.wires : s.extra,
      items = wires ? wireChoices(s) : extras;
    return frame(
      wires ? 'Which parts are in the cable box?' : 'What else is in the cupboard?',
      wires
        ? 'Check both ends. Count each cable only once.'
        : 'Choose any you still have. You can watch without a remote.',
      `<div class="answers">${items.map((x) => row(x, true, keys.includes(x[3]))).join('')}</div>${wires ? '' : `<details class="more"><summary>Anything else in the cupboard</summary>${groups.map(([name, ids]) => `<details><summary>${name}</summary>${ids.map((k) => btn('toggle:' + k, `<span>${K[k].name}<small>${K[k].verdict}</small></span>${mark}`, 'inventory', `aria-pressed="${own(k)}"`)).join('')}</details>`).join('')}</details>`}<div class="foot">${unknown()}${btn('finish', wires ? 'Continue' : 'See plan', 'primary')}</div>${btn('none', wires ? 'No matching parts' : 'Nothing else', 'tool')}`,
    );
  }
  function atlas() {
    return (
      head() +
      `<h2 tabindex="-1">Compare cable ends</h2><p class="hint">Compare the metal ends at the same scale. Look for a label when two ends look alike.</p><div class="atlas">${Object.entries(
        plugs,
      )
        .map(([k, [n, d]]) => `<div class="atlasItem">${plug(k)}<b>${n}</b><small>${d}</small></div>`)
        .join('')}</div>${btn('back', 'Back to cables', 'primary')}`
    );
  }
  function estimateText(r) {
    return r.ready
      ? `Estimated parts: ${price(r.total)} before tax (USD).`
      : 'Check these items before asking for a total.';
  }
  function money(r) {
    return r.ready
      ? `<div class="price"><span>Estimated parts</span><strong>${price(r.total)}</strong></div><p class="small">US prices before tax, ${priceDate}. ${r.loan.length ? 'Borrowed items are excluded. ' : ''}${r.ids.length ? check.pilot : 'Check the delay on your equipment.'}</p>`
      : '<p class="under">A total would be a guess until these checks are done.</p>';
  }
  function lineItems(r) {
    return r.ids
      .map((id) => {
        const part = parts[id];
        return `<div class="bill" data-part="${id}">${pic(part.art)}<span>${part.name}${id === 'receiver' ? ' (optional)' : ''}</span><strong>${price(part.price)}</strong></div>`;
      })
      .join('');
  }
  const bullets = (a) => (a.length ? `<ul>${a.map((t) => `<li>${t}</li>`).join('')}</ul>` : '');
  function plan() {
    const r = quote(s, receiver),
      title = 'Your replay plan';
    const buyer = r.owned.map(
      (t) => `${t.name}: ${t.verdict}. ${[r.next, ...r.hold].includes(t.note) ? '' : t.note}`,
    );
    copy = [
      title,
      estimateText(r),
      `US estimates as of ${priceDate}.`,
      ...(r.ready ? r.ids.map((id) => parts[id].name + ': ' + price(parts[id].price)) : []),
      ...r.loan,
      r.next,
      ...r.hold.slice(1),
      ...buyer,
      ...(r.ready ? [check.pilot, ...r.later] : []),
      pool,
      new URL(setup + '?' + guideQuery(s, receiver), location.href).href,
    ].join('\n');
    const ledger = r.owned
      .map((t) => {
        let v = t.verdict,
          sign =
            v === 'Use it'
              ? 'check'
              : v === 'Use it with an adapter'
                ? 'plus'
                : v === 'Leave it'
                  ? 'close'
                  : 'ask';
        return `<div class="line" data-kind="${t.rule}">${pic(t.art)}<div><strong>${t.name}</strong><span class="verdict ${sign === 'check' ? 'good' : sign === 'plus' ? '' : 'neutral'}">${ico(sign)}${v}</span>${t.note && t.note !== r.next && !r.hold.includes(t.note) ? `<p>${t.note}</p>` : ''}</div></div>`;
      })
      .join('');
    const actions = `<div class="actions">${btn('copy', ico('copy') + 'Copy plan', 'primary')}${btn('print', 'Print or save PDF', 'outline')}</div><p id="feedback" class="notice" role="status"></p><textarea hidden readonly aria-label="Equipment plan to copy"></textarea>`;
    return (
      head() +
      `<div class="result"><section><h2 tabindex="-1">${title}</h2>${stage()}<div class="warning"><h3>${r.ready ? (r.ids.length ? 'Before you buy' : 'Try it now') : 'Check this first'}</h3><p>${r.next}</p>${r.tvTest || r.c?.test === 'fail' ? btn('trial', r.c?.test === 'unknown' ? 'Show the TV check ' + ico('next') : 'Repeat TV check') : ''}</div><section class="buy">${r.ready || r.hold.length > 1 ? `<h3>${r.ready ? (r.ids.length ? 'Missing parts' : r.loan.length ? 'To borrow' : 'You have the parts for a trial') : 'Still to check'}</h3>` : ''}${r.ready ? lineItems(r) : bullets(r.hold.slice(1))}${bullets(r.loan)}${r.ready && ir() && !own('receiver') ? `<label class="offer"><input id="include" type="checkbox" ${receiver ? 'checked' : ''}>Add optional Flirc receiver (${price(parts.receiver.price)})</label>` : ''}${money(r)}</section>${actions}<a class="go" href="${setup}?${guideQuery(s, receiver)}">Continue to planner ${ico('next')}</a><details class="try"><summary>How to try the setup</summary>${bullets(r.later)}</details><p class="safety">${pool}</p></section><section class="ledger"><div class="subhead"><h3>What you found</h3>${btn('edit', 'Edit answers', 'tool')}</div>${ledger || '<p class="hint">You can send this list to school staff to ask about loan equipment.</p>'}<p class="small note">Local replay needs no phone, account or internet.</p></section></div>`
    );
  }
  function trial() {
    return (
      head() +
      `<div class="two"><section class="left"><figure class="stage"><svg class="wiring" viewBox="0 0 480 156" role="img" aria-label="Camera connected directly to the screen with the camera cable"><path d="M13 91C-27 159 227 161 238 111S265 60 286 60" fill="none" stroke="var(--body)" stroke-width="5"/><use href="#${K[best().k].art}" x="3" y="16" width="165" height="110"/><use href="#tv" x="279" y="0" width="196" height="131"/></svg></figure></section><section><h2 tabindex="-1">What stays on the screen?</h2><p class="hint">Leave the camera connected for 10 minutes without recording. Wave at the lens.</p><div class="answers">${row(['tv', 'I see my wave', 'No icons cover the live picture.', 'pass'])}${row(['icons', 'Icons stay on the picture', 'A battery symbol or date stays visible.', 'fail'])}${row(['blank', 'The picture stops', 'The camera sleeps or the TV goes blank.', 'failOff'])}</div>${unknown()}</section></div>`
    );
  }
  function render(focus = true) {
    main.dataset.page = page;
    const view = pages[page]
      ? question
      : { plan, trial, atlas, cameras: cameraList, wires: bulk, extra: bulk }[page];
    main.innerHTML = view();
    live.textContent = '';
    if (focus) {
      main.querySelector('h2').focus({ preventScroll: true });
      main.scrollIntoView({ block: 'start', behavior: 'instant' });
    }
  }
  let previous;
  function go(dest) {
    stack.push(previous);
    page = dest;
    render();
  }
  function back() {
    const last = stack.pop();
    if (!last) {
      if (page === 'plan') {
        page = 'pc';
        render();
      } else location.assign(setup);
      return;
    }
    s = last.before;
    page = last.page;
    receiver = last.receiver;
    adding = last.adding;
    render();
  }
  let adding = false;
  function setPC(k) {
    s.pc = k;
    s.out = '';
    if (k === 'linuxLaptop' || k === 'linuxDesktop') {
      s.pc = 'linux';
      s.body = k === 'linuxLaptop' ? 'laptop' : 'desktop';
    } else if (['g24', 'g14', 'thin'].includes(k)) s.body = 'desktop';
    go(pcOK() ? 'output' : 'camera');
  }
  function addCam(key) {
    let [k, port = ''] = key.split(':');
    if (!adding) s.cams = [];
    if (k === 'usbTrial') k = 'unknown';
    if (k === 'unknown' || k === 'none') {
      s.camState = s.cams.length ? 'owned' : k;
      go(s.cams.length ? 'cameras' : 'screen');
      adding = false;
      return;
    }
    s.cams.push({ k, port, test: 'unknown' });
    s.camState = 'owned';
    go('cameras');
    adding = false;
  }
  function answer(v) {
    if (page === 'trial') {
      const target = best();
      stack.pop();
      if (v !== 'unknown') target.test = v === 'pass' ? 'pass' : 'fail';
      page = 'plan';
      render();
      return;
    }
    if (page === 'cameras') {
      adding = false;
      go('screen');
      return;
    }
    if (page === 'extra' || page === 'wires') {
      const cables = page === 'wires',
        arr = cables ? 'wires' : 'extra',
        field = cables ? 'wireState' : 'extraState';
      if (v !== 'finish') s[arr] = [];
      s[field] = s[arr].length ? 'owned' : v === 'unknown' ? 'unknown' : 'none';
      if (!ir() || own('receiver')) receiver = false;
      go(cables ? 'extra' : 'plan');
      return;
    }
    if (page === 'pc') s.body = v === 'desktop' ? 'desktop' : 'laptop';
    if (pages[v]) {
      go(v);
      return;
    }
    switch (stageIndex()) {
      case 0:
        if (page === 'output') {
          s.out = v === 'unknown' ? 'unknown' : v.slice(4);
          go('camera');
        } else setPC(v);
        break;
      case 1:
        addCam(v);
        break;
      case 2:
        setScreen(s, v);
        s.wires = s.wires.filter((id) => wireChoices(s).some((r) => r[3] === id));
        go('wires');
        break;
    }
  }
  async function copyPlan() {
    let status = document.getElementById('feedback'),
      area = main.querySelector('textarea');
    try {
      await navigator.clipboard.writeText(copy);
      status.textContent = 'Plan copied. Paste it into a message.';
    } catch {
      area.hidden = false;
      area.value = copy;
      area.focus();
      area.select();
      status.textContent = 'Copy the selected text into a message.';
    }
  }
  main.addEventListener('click', (e) => {
    const el = e.target.closest('[data-go]');
    if (!el) return;
    const [verb, ...rest] = el.dataset.go.split(':'),
      key = rest.join(':');
    // A changed answer must replace the old selection, even when adding a second camera.
    previous = { page, before: structuredClone(s), receiver, adding };
    switch (verb) {
      case 'back':
        back();
        break;
      case 'edit':
        adding = false;
        go('pc');
        break;
      case 'answer':
        answer(key);
        break;
      case 'unknown':
      case 'none':
      case 'finish':
        answer(verb);
        break;
      case 'screen':
      case 'trial':
      case 'atlas':
        go(verb);
        break;
      case 'toggle': {
        const arr = page === 'wires' ? s.wires : s.extra;
        const i = arr.indexOf(key);
        if (i === -1) arr.push(key);
        else arr.splice(i, 1);
        el.setAttribute('aria-pressed', String(i === -1));
        live.textContent = arr.length + ' selected.';
        break;
      }
      case 'prefer':
        s.cams.forEach((c, i) => (c.preferred = i === Number(key)));
        render();
        break;
      case 'another':
        adding = true;
        go('camera');
        break;
      case 'remove':
        s.cams.splice(+key, 1);
        if (!s.cams.length) {
          s.camState = 'unknown';
          adding = false;
          page = 'camera';
        }
        render();
        break;
      case 'copy':
        copyPlan();
        break;
      case 'print': {
        const det = main.querySelector('.try'),
          was = det.open;
        det.open = true;
        window.print();
        det.open = was;
        break;
      }
    }
  });
  main.addEventListener('change', (e) => {
    if (e.target.id === 'include') {
      receiver = e.target.checked;
      render(false);
      document.getElementById('include').focus({ preventScroll: true });
      live.textContent = 'Estimated parts ' + price(quote(s, receiver).total);
    }
  });
  main.addEventListener('keydown', (e) => {
    if (e.key === 'Escape') back();
  });
  render(false);
  document.getElementById('equipment-reference').open = false;
}
