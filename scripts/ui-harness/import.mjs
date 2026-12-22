// Dev-only `import` scenario: the Import page on a made-up card (3 nights, 2 targets, 4 filters, flats, darks, bias,
// 6 frames in review, 40 known). It keeps state like the real commands do: a tick or a correction moves frames between
// groups, a template changes the folders, an import runs and reports by events.
//   HARNESS_SCENARIO=import npm run ui:harness, then http://localhost:1430/import
// `POST http://127.0.0.1:8790/api/harness_import {"state": …}` puts it into a state (then reload the page): empty, reading,
// ready, blocked, running, done, failures, cancelled, interrupted, zero, big (7 576 frames); with a second folder: second,
// second_missing (its drive is not connected), second_running, second_interrupted, second_failures, second_done. Every
// state but `empty` has older imports behind "Past imports".
// Shapes: `src/types/import.ts`. The rules here are a sketch of `import::plan`; the page is what is looked at.
import zlib from 'node:zlib';

const MB = 1024 ** 2;
const GB = 1024 ** 3;
const SOURCE = 'E:\\ASIAIR\\Autorun';
const LIBRARY = 'D:\\Astro\\Library';
const SECOND = 'F:\\Astro copies';
const CAMERA = 'ZWO ASI2600MM Pro';
const TEMPLATES = {
  light: 'Lights/{target}/{night}/{filter}', flat: 'Flats/{camera}/{night}/{filter}', darkFlat: 'Dark flats/{camera}/{night}',
  dark: 'Darks/{camera}/{exposure}_gain{gain}_{temp}', bias: 'Bias/{camera}/gain{gain}', master: 'Masters/{camera}',
};
const TOKENS = ['target', 'night', 'filter', 'camera', 'exposure', 'gain', 'temp', 'offset', 'binning', 'telescope', 'type'];
const defaults = () => ({ libraryPath: LIBRARY, secondCopyPath: null, timeZone: null, templates: { ...TEMPLATES }, followUp: { group: true, matchCalibration: true, analyze: true } });

let nextId = 1;
function frame(over) {
  const id = nextId++;
  const relPath = over.relPath;
  return {
    id, sourcePath: `${SOURCE}\\${relPath.replace(/\//g, '\\')}`, relPath, fileName: relPath.split('/').pop(), size: 50.1 * MB, modifiedAt: '2026-11-15T04:12:00Z',
    format: 'FITS', imageType: 'Light', object: null, filter: null, instrume: CAMERA, telescop: 'FSQ-106EDX4', exptime: 300, gain: 100, offset: 50, binning: '1x1',
    ccdTemp: -9.9, setTemp: -10, dateObs: null, dateLoc: null, night: null, editType: null, editObject: null, editFilter: null, editInstrume: null, suggestedType: null,
    reviewReasons: [], reviewed: false, known: 'new', knownFileId: null, selected: true, destRel: null, copyStatus: 'pending', secondStatus: null, fileId: null, error: null, secondError: null,
    ...over,
  };
}
const pad = (n, w = 4) => String(n).padStart(w, '0');
const clock = (night, minutes) => new Date(Date.parse(`${night}T19:00:00Z`) + minutes * 60000).toISOString().slice(0, 19);

function card(perFilter = 1) {
  nextId = 1;
  const out = [];
  const nights = [['2026-11-13', 'M 31', ['L', 'Ha']], ['2026-11-14', 'M 31', ['L', 'Ha']], ['2026-11-14', 'NGC 1499', ['OIII', 'SII']], ['2026-11-15', 'NGC 1499', ['OIII', 'SII']]];
  nights.forEach(([night, object, filters], k) => filters.forEach((filter, f) => {
    const n = (14 + k * 2 + f * 3) * perFilter;
    for (let i = 1; i <= n; i++) {
      const at = clock(night, (i + f * n + (k === 2 ? 220 : 0)) * 5.2 / perFilter);
      out.push(frame({ relPath: `Light/${object.replace(' ', '')}/Light_${object.replace(' ', '')}_300.0s_Bin1_2600MM_${filter}_gain100_${at.replace(/[-:]/g, '').replace('T', '-')}_-10.0C_${pad(i)}.fit`, object, filter, night, dateLoc: at }));
    }
  }));
  for (const [night, filters] of [['2026-11-14', ['L', 'Ha']], ['2026-11-15', ['OIII', 'SII']]]) {
    filters.forEach((filter, f) => { for (let i = 1; i <= 20; i++) out.push(frame({ relPath: `Flat/Flat_2.1s_Bin1_2600MM_${filter}_gain100_${pad(i)}.fit`, imageType: 'Flat', filter, exptime: 2.1, night, dateLoc: `${night}T18:${pad(f * 20 + i, 2)}:07` })); });
  }
  for (let i = 1; i <= 20; i++) out.push(frame({ relPath: `Dark/Dark_300.0s_Bin1_2600MM_gain100_${pad(i)}.fit`, imageType: 'Dark', night: '2026-11-15', dateLoc: clock('2026-11-15', 700 + i * 5) }));
  for (let i = 1; i <= 30; i++) out.push(frame({ relPath: `Bias/Bias_1.0ms_Bin1_2600MM_gain100_${pad(i)}.fit`, imageType: 'Bias', exptime: 0.000032, night: '2026-11-15', dateLoc: `2026-11-16T09:12:${pad(i, 2)}` }));
  const wait = { selected: false };
  for (let i = 1; i <= 3; i++) out.push(frame({ ...wait, relPath: `Flat/Light_2.1s_Bin1_2600MM_OIII_gain100_${pad(i)}.fit`, filter: 'OIII', object: 'FlatWizard', exptime: 2.1, night: '2026-11-15', dateLoc: `2026-11-15T18:4${i}:07`, suggestedType: 'Flat', reviewReasons: ['type_conflict'] }));
  out.push(frame({ ...wait, relPath: 'Light/Light_300.0s_Bin1_2600MM_L_gain100_0099.fit', filter: 'L', night: '2026-11-14', dateLoc: '2026-11-15T03:41:20', reviewReasons: ['no_target'] }));
  out.push(frame({ ...wait, relPath: 'Light/M31/Light_M31_300.0s_Bin1_2600MM_Ha_gain100_0042.fit', object: 'M 31', filter: 'Ha', night: '2026-11-13', dateLoc: '2026-11-14T02:20:11', reviewReasons: ['possible_duplicate'] }));
  out.push(frame({ ...wait, relPath: 'Light/M31/Light_M31_300.0s_Bin1_2600MM_Ha_gain100_0043.fit', imageType: null, instrume: null, telescop: null, exptime: null, gain: null, offset: null, binning: null, ccdTemp: null, setTemp: null, size: 11 * MB, reviewReasons: ['unreadable'], error: 'the file ends inside its header' }));
  const kinds = ['in_catalog', 'in_catalog', 'in_catalog', 'rejected', 'imported_before', 'duplicate_in_source', 'app_output'];
  for (let i = 1; i <= 40; i++) out.push(frame({ relPath: `Light/M31/Light_M31_300.0s_Bin1_2600MM_L_gain100_20261108_${pad(i)}.fit`, object: 'M 31', filter: 'L', night: '2026-11-08', dateLoc: clock('2026-11-08', i * 5.2), selected: false, known: kinds[i % kinds.length], knownFileId: 900 + i }));
  return out;
}

const type = (i) => i.editType ?? i.imageType;
const lightish = (t) => t === null || t === 'Light' || t === 'MasterLight';
const section = (i) => (i.known !== 'new' ? 'known' : !i.reviewed && i.reviewReasons.length ? 'review' : 'new');
const keyOf = (i) => JSON.stringify([section(i), i.night, lightish(type(i)) ? i.editObject ?? i.object : null, type(i), lightish(type(i)) || ['Flat', 'MasterFlat'].includes(type(i)) ? i.editFilter ?? i.filter : null]);
const KINDS = ['new', 'in_catalog', 'rejected', 'imported_before', 'duplicate_in_source', 'app_output'];
const ORDER = ['Light', 'Flat', 'DarkFlat', 'Dark', 'Bias'];
/** Missing values come last. */
const last = (a, b) => (a === b ? 0 : a === null ? 1 : b === null ? -1 : a.localeCompare(b));
const tickable = (i) => i.known !== 'app_output' && !i.reviewReasons.includes('unreadable');

function reasons(i) {
  if (i.reviewReasons.includes('unreadable') || i.known !== 'new') return i.reviewReasons;
  const out = [];
  if (i.editType === null && i.imageType === null) out.push('no_type');
  else if (i.editType === null && i.suggestedType) out.push('type_conflict');
  if (type(i) === 'Light' && !(i.editObject ?? i.object)) out.push('no_target');
  if (!i.night) out.push('no_date');
  if (i.reviewReasons.includes('possible_duplicate')) out.push('possible_duplicate');
  return out;
}

function destination(i, templates) {
  const t = type(i);
  const key = t === null ? null : t.startsWith('Master') ? 'master' : t === 'DarkFlat' ? 'darkFlat' : t.toLowerCase();
  const values = {
    target: i.editObject ?? i.object, night: i.night, filter: i.editFilter ?? i.filter, camera: i.editInstrume ?? i.instrume, exposure: i.exptime === null ? null : `${i.exptime}s`,
    gain: i.gain, temp: i.setTemp === null ? null : `${i.setTemp}C`, offset: i.offset, binning: i.binning, telescope: i.telescop, type: t,
  };
  return `${(key ? templates[key] : 'Unsorted/{camera}/{night}').replace(/\{(\w+)\}/g, (_, n) => values[n] ?? 'Unknown')}/${i.fileName}`;
}

function checkTemplates(templates) {
  for (const text of Object.values(templates)) {
    const refuse = (why) => { throw new Error(`Folder template "${text}": ${why}`); };
    if (!text.trim()) refuse('it is empty');
    if (/^[\\/]|^[A-Za-z]:/.test(text)) refuse('it must be relative to the library folder');
    if (text.split('/').some((s) => !s.trim())) refuse('it has an empty folder name');
    if (text.split('/').some((s) => /^[. ]+$/.test(s))) refuse('".." is not a folder name');
    for (const [, name] of text.matchAll(/\{([^}]*)\}/g)) if (!TOKENS.includes(name)) refuse(`{${name}} is not a known token`);
  }
}

/** A star field as PNG bytes (a browser reads the image type from the bytes, not from the `image/jpeg` label). */
function stars(seed) {
  const [w, h] = [480, 320];
  let s = seed * 7919 + 17;
  const rnd = () => { s = (s * 1103515245 + 12345) & 0x7fffffff; return s / 0x7fffffff; };
  const px = Buffer.alloc((w + 1) * h);
  for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) {
    const d = Math.hypot((x - 250) / 1.8 + (y - 160) * 0.5, y - 160 - (x - 250) * 0.25);
    px[y * (w + 1) + 1 + x] = 26 + rnd() * 16 + 130 * Math.exp(-d / 38);
  }
  for (let n = 0; n < 260; n++) {
    const [cx, cy, r, a] = [rnd() * w, rnd() * h, 0.6 + rnd() ** 6 * 3, 90 + rnd() * 165];
    for (let y = Math.max(0, cy - 8 | 0); y < Math.min(h, cy + 8); y++) for (let x = Math.max(0, cx - 8 | 0); x < Math.min(w, cx + 8); x++) {
      const at = y * (w + 1) + 1 + x;
      px[at] = Math.min(255, px[at] + a * Math.exp(-((x - cx) ** 2 + (y - cy) ** 2) / (2 * r * r)));
    }
  }
  const chunk = (name, data) => {
    const body = Buffer.concat([Buffer.from(name), data]);
    const out = Buffer.alloc(body.length + 8);
    out.writeUInt32BE(data.length, 0); body.copy(out, 4); out.writeUInt32BE(zlib.crc32(body), body.length + 4);
    return out;
  };
  const head = Buffer.alloc(13); head.writeUInt32BE(w, 0); head.writeUInt32BE(h, 4); head[8] = 8;
  return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk('IHDR', head), chunk('IDAT', zlib.deflateSync(px)), chunk('IEND', Buffer.alloc(0))]);
}

export function importHandlers(emit) {
  let options = defaults();
  let runs = [];
  let items = [];
  let timer = null;

  const run = (id) => { const r = runs.find((x) => x.id === id); if (!r) throw new Error(`Import ${id} no longer exists`); return r; };
  const copiedItem = (i) => i.copyStatus === 'cataloged';
  const counts = () => ({
    toCopy: items.filter((i) => i.selected && i.copyStatus === 'pending').length, toCatalog: 0,
    secondCopied: items.filter((i) => i.secondStatus === 'placed').length, secondFailed: items.filter((i) => i.secondStatus === 'failed').length,
    secondToCopy: items.filter((i) => copiedItem(i) && i.secondStatus === 'pending').length,
    found: items.length, selected: items.filter((i) => i.selected).length, known: items.filter((i) => i.known !== 'new').length,
    needsReview: items.filter((i) => section(i) === 'review').length, copied: items.filter((i) => i.copyStatus === 'cataloged').length, failed: items.filter((i) => i.copyStatus === 'failed').length,
  });
  const NONE = { found: 0, selected: 0, known: 0, needsReview: 0, copied: 0, failed: 0, toCopy: 0, secondCopied: 0, secondFailed: 0, secondToCopy: 0, toCatalog: 0 };
  /** A past import has counts of its own; the frames are the shown one's. */
  const view = (r) => ({ ...r, libraryPath: r.options.libraryPath, secondCopyPath: r.options.secondCopyPath, counts: r.counts ?? (r.status === 'scanning' ? NONE : counts()), edited: r.status === 'ready' && r.edited });
  const newRun = (status, over = {}) => ({
    id: (runs[0]?.id ?? 0) + 1, sourcePath: SOURCE, libraryPath: options.libraryPath, secondCopyPath: null, options, status, error: null, summary: null,
    otherFiles: { txt: 4, jpg: 12 }, sourceErrors: [{ path: `${SOURCE}\\.athenaeum`, error: 'a working folder of Athenaeum; it was not opened' }],
    createdAt: new Date().toISOString(), startedAt: null, finishedAt: null, computerTimeZone: 'America/Denver', edited: false, ...over,
  });

  /** Older imports, for the list. */
  function history(n) {
    return Array.from({ length: n }, (_, k) => {
      const files = 60 + ((k * 37) % 180);
      const at = new Date(Date.parse('2026-11-12T08:10:00Z') - k * 3.3 * 86400000).toISOString();
      const second = k % 3 === 0 ? SECOND : null;
      const lacks = k === 3 ? 12 : 0;
      const failed = k === 1 ? 2 : 0;
      const left = k === 2 ? 40 : 0;
      const status = k === 2 || k === 3 ? 'cancelled' : 'done';
      const copied = files - failed - left;
      return {
        ...newRun(status, { createdAt: at, startedAt: at, finishedAt: at, sourcePath: k % 4 === 1 ? 'G:\\N.I.N.A\\2026-11 Backyard with a long folder name\\Lights and everything else' : SOURCE }),
        id: n - k, options: { ...defaults(), secondCopyPath: second },
        counts: { ...NONE, found: files, selected: files, copied, failed, secondCopied: second ? copied - lacks : 0, secondToCopy: lacks },
        summary: {
          copied, adopted: 0, skippedKnown: 0, skippedUnticked: 0, skippedReview: 0, failed, bytes: copied * 50.1 * MB, secondCopied: second ? copied - lacks : 0, secondFailed: 0,
          allVerified: status === 'done' && failed === 0, lightsWithoutCalibration: [], followUpErrors: [],
        },
      };
    });
  }

  function page(r, groupId = null, offset = 0, limit = 0, failedOnly = false) {
    const groups = new Map();
    const folders = new Map();
    for (const i of r.status === 'scanning' ? [] : items) {
      const id = keyOf(i);
      const [sec, night, target, frameType, filter] = JSON.parse(id);
      const g = groups.get(id) ?? { id, section: sec, night, target, frameType, filter, count: 0, selectedCount: 0, tickableCount: 0, knownKinds: [], totalExposure: 0, totalBytes: 0 };
      g.count += 1; g.selectedCount += i.selected ? 1 : 0; g.tickableCount += tickable(i) ? 1 : 0; g.knownKinds = KINDS.filter((k) => k === i.known || g.knownKinds.includes(k)); g.totalExposure += i.exptime ?? 0; g.totalBytes += i.size;
      groups.set(id, g);
      i.destRel = tickable(i) ? destination(i, r.options.templates) : null;
      if (!i.selected) continue;
      const path = i.destRel.slice(0, i.destRel.lastIndexOf('/'));
      const f = folders.get(path) ?? { path, count: 0, bytes: 0, exists: path.startsWith('Lights/M 31/2026-11-13') || path.startsWith('Bias/') };
      f.count += 1; f.bytes += i.size;
      folders.set(path, f);
    }
    const sections = ['review', 'new', 'known'];
    const sorted = [...groups.values()].sort((a, b) => sections.indexOf(a.section) - sections.indexOf(b.section) || last(a.night, b.night)
      || last(a.target, b.target) || ORDER.indexOf(a.frameType) - ORDER.indexOf(b.frameType) || String(a.filter).localeCompare(String(b.filter)));
    const of = items.filter((i) => (groupId === null || keyOf(i) === groupId) && (!failedOnly || i.copyStatus === 'failed' || i.secondStatus === 'failed'));
    const required = items.filter((i) => i.selected).reduce((n, i) => n + i.size, 0) * 1.01;
    const free = r.blocked ? 6.2 * GB : 1430 * GB;
    const second = r.options.secondCopyPath;
    const secondBlockers = r.status === 'ready' && second && r.secondMissing ? [`The folder for the second copy, ${second}, is not there.`] : [];
    const blockers = r.status !== 'ready' ? [] : [
      ...secondBlockers,
      !items.some((i) => i.selected) && 'No frames are ticked.', !r.options.libraryPath && 'Choose a library folder.',
      required > free && `There is not enough free space for the ticked frames: the library needs ${(required / GB).toFixed(1)} GB and has 6.2 GB.`,
    ].filter(Boolean);
    return {
      run: view(r), groups: sorted, folders: [...folders.values()].sort((a, b) => a.path.localeCompare(b.path)),
      space: { requiredBytes: required, freeBytes: free, secondRequiredBytes: second ? required : null, secondFreeBytes: second && !r.secondMissing ? 812 * GB : null, ok: required <= free }, blockers, secondBlockers,
      items: of.slice(offset, offset + limit), itemsTotal: of.length,
    };
  }

  function summarize(r, status) {
    const c = counts();
    r.status = status;
    r.finishedAt = new Date().toISOString();
    r.summary = {
      copied: c.copied, adopted: 0, skippedKnown: items.filter((i) => i.known !== 'new' && !i.selected).length, skippedUnticked: items.filter((i) => section(i) === 'new' && !i.selected).length,
      skippedReview: items.filter((i) => section(i) === 'review' && !i.selected).length, failed: c.failed, bytes: items.filter((i) => i.copyStatus === 'cataloged').reduce((n, i) => n + i.size, 0),
      secondCopied: c.secondCopied, secondFailed: c.secondFailed, allVerified: status === 'done' && c.copied === c.selected && (!r.options.secondCopyPath || c.secondCopied === c.selected),
      lightsWithoutCalibration: [{ frameSetId: 41, name: 'NGC 1499', filter: 'SII', lights: 41, missing: ['dark'] }, { frameSetId: 40, name: 'M 31', filter: 'Ha', lights: 36, missing: ['flat', 'dark'] }],
      followUpErrors: [],
    };
  }

  function copyRun(r, stopAt = Infinity) {
    clearInterval(timer);
    const chosen = items.filter((i) => i.selected);
    const second = r.options.secondCopyPath !== null;
    const one = chosen.reduce((n, i) => n + i.size, 0);
    const bytesTotal = one * (second ? 2 : 1);
    let follow = 0;
    timer = setInterval(() => {
      const done = chosen.filter(copiedItem).length;
      const tried = chosen.filter((i) => i.copyStatus !== 'pending').length;
      const waits = chosen.filter((i) => copiedItem(i) && i.secondStatus === 'pending');
      if (r.status === 'copying' && second && tried >= chosen.length && waits.length) {
        waits[0].secondStatus = 'placed';
        const made = done - waits.length + 1;
        emit('import-progress', { runId: r.id, phase: 'copying', place: 'second', current: made, total: done, bytesDone: one + (one * made) / done, bytesTotal, currentFile: waits[0].destRel ?? waits[0].relPath });
        return;
      }
      const tell = (over) => emit('import-progress', { runId: r.id, phase: r.status, place: r.status === 'copying' ? 'library' : null, current: done, total: chosen.length, bytesDone: chosen.slice(0, done).reduce((n, i) => n + i.size, 0), bytesTotal, currentFile: chosen[done]?.relPath ?? null, ...over });
      if (r.status === 'copying') {
        if (done >= Math.min(chosen.length, stopAt)) { if (done >= chosen.length) r.status = 'cataloging'; tell(); return; }
        Object.assign(chosen[done], { copyStatus: 'cataloged', secondStatus: second ? 'pending' : null });
        tell();
      } else {
        follow += 5;
        tell({ phase: r.status, current: Math.min(follow, chosen.length), total: chosen.length, bytesDone: 0, bytesTotal: 0 });
        if (follow < chosen.length) return;
        follow = 0;
        if (r.status === 'cataloging') { r.status = 'following_up'; return; }
        clearInterval(timer);
        summarize(r, 'done');
        emit('import-complete', { runId: r.id, status: 'done' });
      }
    }, 120);
  }

  function setState(state) {
    clearInterval(timer);
    options = defaults();
    items = card(state === 'big' ? 50 : 1);
    const started = { startedAt: new Date(Date.now() - 90000).toISOString() };
    const chosen = items.filter((i) => i.selected);
    const copied = (n) => chosen.slice(0, n).forEach((i) => { i.copyStatus = 'cataloged'; });
    const seconds = (n) => { copied(chosen.length); chosen.forEach((i, k) => { i.secondStatus = k < n ? 'placed' : 'pending'; }); };
    if (state.startsWith('second')) options.secondCopyPath = SECOND;
    switch (state) {
      case 'empty': runs = []; options.libraryPath = null; break;
      case 'reading': {
        const r = newRun('scanning');
        runs = [r];
        let n = 60;
        timer = setInterval(() => { n = Math.min(items.length - 40, n + 1); emit('import-progress', { runId: r.id, phase: 'scanning', step: 'reading', current: n, total: items.length, bytesDone: 0, bytesTotal: 0, currentFile: items[n].relPath }); }, 200);
        break;
      }
      case 'ready': case 'big': runs = [newRun('ready')]; break;
      case 'blocked': runs = [newRun('ready', { blocked: true })]; break;
      case 'zero': items = []; runs = [newRun('ready')]; break;
      case 'running': runs = [newRun('copying', started)]; copied(70); copyRun(runs[0], 190); break;
      case 'done': runs = [newRun('done', started)]; copied(chosen.length); summarize(runs[0], 'done'); break;
      case 'failures':
        runs = [newRun('done', started)]; copied(chosen.length);
        [['The file has changed since the review.', 12], ['The copy differed from the original twice. The library’s drive may be failing.', 61], ['The file could not be read: Access is denied. (os error 5)', 62]].forEach(([error, n]) => Object.assign(chosen[n], { copyStatus: 'failed', error }));
        summarize(runs[0], 'done'); runs[0].summary.followUpErrors = ['NGC 1499 could not be analyzed: the star detector found no stars in 2 frames'];
        break;
      case 'cancelled': runs = [newRun('cancelled', started)]; copied(80); summarize(runs[0], 'cancelled'); break;
      case 'interrupted': runs = [newRun('interrupted', { ...started, error: `The source folder ${SOURCE} is not available (The system cannot find the path specified). Connect it again and resume; what was copied stays.` })]; copied(80); break;
      case 'second': runs = [newRun('ready')]; break;
      case 'second_missing': runs = [newRun('ready', { secondMissing: true })]; break;
      case 'second_running': runs = [newRun('copying', started)]; seconds(60); copyRun(runs[0]); break;
      case 'second_interrupted': runs = [newRun('interrupted', { ...started, error: `The library is complete; second copies are missing. The folder for the second copies ${SECOND} is not available (The system cannot find the path specified). Connect it again and resume; what was copied stays.` })]; seconds(60); break;
      case 'second_failures':
        runs = [newRun('done', started)]; seconds(chosen.length);
        [12, 61].forEach((n) => Object.assign(chosen[n], { secondStatus: 'failed', secondError: 'The copy differed from the original twice. The second copy’s drive may be failing.' }));
        summarize(runs[0], 'done');
        break;
      case 'second_done': runs = [newRun('done', started)]; seconds(chosen.length); summarize(runs[0], 'done'); break;
      default: throw new Error(`no such state: ${state}`);
    }
    if (state !== 'empty') {
      const past = history(24);
      runs.forEach((r) => { r.id += past.length; });
      runs = [...runs, ...past];
    }
    return state;
  }
  setState(process.env.HARNESS_IMPORT_STATE || 'ready');

  return {
    harness_import: ({ state }) => setState(state),
    list_imports: () => runs.map(view),
    get_import_options: () => options,
    get_import_plan: ({ runId, groupId, offset, limit, failedOnly }) => page(run(runId), groupId, offset, Math.min(limit, 2000), failedOnly),
    set_import_options: ({ runId, options: next }) => {
      checkTemplates(next.templates);
      options = next;
      if (runId === null || runId === undefined) return null;
      Object.assign(run(runId), { options: next, secondMissing: false });
      return page(run(runId));
    },
    edit_import_items: ({ runId, itemIds, groupId, edit }) => {
      const chosen = items.filter((i) => (groupId ? keyOf(i) === groupId : itemIds.includes(i.id)));
      if (!chosen.length) throw new Error('These frames are no longer in this group; the plan has changed');
      if (edit.selected && !chosen.some(tickable)) throw new Error('These files cannot be imported: they cannot be read, or are Athenaeum’s own working files');
      run(runId).edited = true;
      for (const i of chosen) {
        const waited = section(i) === 'review';
        for (const [from, to] of [['frameType', 'editType'], ['target', 'editObject'], ['filter', 'editFilter'], ['camera', 'editInstrume']]) if (from in edit) i[to] = edit[from];
        const before = i.reviewReasons;
        i.reviewReasons = reasons(i);
        if (i.reviewReasons.some((r) => !before.includes(r))) { i.reviewed = false; if (i.known === 'new') i.selected = false; }
        else if (waited && !i.reviewReasons.length) { i.reviewed = true; i.selected = true; }
        if ('selected' in edit && tickable(i)) { i.selected = edit.selected; if (edit.selected) i.reviewed = true; }
      }
      return page(run(runId));
    },
    scan_import_source: ({ sourcePath }) => {
      clearInterval(timer);
      const r = newRun('scanning', { sourcePath });
      items = card();
      runs = [r, ...runs.filter((x) => x.startedAt)];
      const steps = ['listing', 'reading', 'comparing'];
      let n = 0;
      timer = setInterval(() => {
        n += steps[0] === 'listing' ? 40 : 8;
        if (n >= items.length) { steps.shift(); n = 1; }
        if (steps.length) { emit('import-progress', { runId: r.id, phase: 'scanning', step: steps[0], current: n, total: steps[0] === 'listing' ? 0 : items.length, bytesDone: 0, bytesTotal: 0, currentFile: items[n].relPath }); return; }
        clearInterval(timer);
        r.status = 'ready';
        emit('import-complete', { runId: r.id, status: 'ready' });
      }, 100);
      return view(r);
    },
    start_import: ({ runId }) => { const r = run(runId); r.status = 'copying'; r.startedAt = new Date().toISOString(); copyRun(r); return view(r); },
    resume_import: ({ runId, retryFailed }) => {
      const r = run(runId);
      if (retryFailed) for (const i of items) {
        if (i.copyStatus === 'failed') Object.assign(i, { copyStatus: 'pending', error: null });
        if (i.secondStatus === 'failed') Object.assign(i, { secondStatus: 'pending', secondError: null });
      }
      Object.assign(r, { status: 'copying', error: null, finishedAt: null, summary: null });
      items.sort((a, b) => (b.copyStatus === 'cataloged') - (a.copyStatus === 'cataloged'));
      copyRun(r);
      return view(r);
    },
    cancel_import: ({ runId }) => {
      clearInterval(timer);
      const r = run(runId);
      setTimeout(() => {
        if (r.startedAt) summarize(r, 'cancelled'); else r.status = 'cancelled';
        emit('import-complete', { runId, status: 'cancelled' });
      }, 700);
      return null;
    },
    get_import_preview: ({ itemId }) => stars(itemId),
    browse_directories: ({ path }) => {
      const dirs = { '': ['D:\\Astro', 'E:\\', 'F:\\'], 'F:\\': ['F:\\Astro copies'], 'E:\\': ['E:\\ASIAIR'], 'E:\\ASIAIR': ['E:\\ASIAIR\\Autorun', 'E:\\ASIAIR\\Plan'], 'D:\\Astro': ['D:\\Astro\\Library'] }[path ?? ''] ?? [];
      return { current: path || '/', parent: null, directories: dirs.map((p) => ({ name: p.split('\\').filter(Boolean).pop(), path: p })) };
    },
  };
}
