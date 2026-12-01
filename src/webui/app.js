/* SEZOY Bootstrap Creator — app logic.
   Giu nguyen API/route hien co. Them: hamburger, tab, render danh sach dia.
   i18n: bundle duoc chen o placeholder duoi day (server thay bang JSON). */
/*__I18N__*/

const H = { 'X-SEZOY-Request': '1' };

/* ---------- helpers i18n ---------- */
function lang() { try { return localStorage.getItem('sezoy-lang') || 'en'; } catch (e) { return 'en'; } }
function t(k) {
  const f = (I18N[lang()] && I18N[lang()].translations) || {};
  const b = (I18N.en && I18N.en.translations) || {};
  return f[k] || b[k] || k;
}
function applyI18n(root) {
  (root || document).querySelectorAll('[data-i18n]').forEach(el => {
    el.textContent = t(el.getAttribute('data-i18n'));
  });
}

/* ---------- DOM ---------- */
const $ = id => document.getElementById(id);
const out = $('out'), er = $('err');
const stateEl = $('state'), codeEl = $('code');
const qtext = $('qtext'), qbar = $('qbar');

async function j(method, path, body) {
  const opt = { method, headers: { ...H } };
  if (body !== undefined) { opt.headers['Content-Type'] = 'application/json'; opt.body = JSON.stringify(body); }
  const r = await fetch(path, opt);
  let v = null; try { v = await r.json(); } catch (e) { }
  return [r.status, v || {}];
}
function show(s, v) {
  if (out) out.textContent = JSON.stringify(v, null, 2);
  if (er) er.textContent = s >= 400 ? (t('err_prefix') + ' ' + s + ' ' + (v.message || v.error || '')) : '';
}

/* ---------- sidebar + tab ---------- */
const sidebar = $('sidebar'), menu = $('menu');
const isNarrow = () => window.matchMedia('(max-width:760px)').matches;

// Trên màn hẹp: sidebar là drawer, mặc định ĐÓNG.
if (isNarrow()) {
  sidebar.classList.add('collapsed');
  menu.setAttribute('aria-expanded', 'false');
}

menu.addEventListener('click', () => {
  const open = menu.getAttribute('aria-expanded') === 'true';
  menu.setAttribute('aria-expanded', String(!open));
  sidebar.classList.toggle('collapsed');
});

function selectTab(name) {
  document.querySelectorAll('.nav-item').forEach(b => {
    const on = b.dataset.tab === name;
    b.classList.toggle('is-active', on);
    b.setAttribute('aria-selected', String(on));
  });
  document.querySelectorAll('.panel').forEach(p => {
    const on = p.id === 'p-' + name;
    p.classList.toggle('is-active', on);
    p.hidden = !on;
  });
  if (window.matchMedia('(max-width:760px)').matches) {
    sidebar.classList.add('collapsed');
    menu.setAttribute('aria-expanded', 'false');
  }
}
document.querySelectorAll('.nav-item').forEach(b => {
  b.addEventListener('click', () => selectTab(b.dataset.tab));
});
// Phim tab trong sidebar
sidebar.addEventListener('keydown', e => {
  const items = [...document.querySelectorAll('.nav-item')];
  const i = items.indexOf(document.activeElement);
  if (i < 0) return;
  if (e.key === 'ArrowDown') { e.preventDefault(); items[Math.min(i + 1, items.length - 1)].focus(); }
  if (e.key === 'ArrowUp') { e.preventDefault(); items[Math.max(i - 1, 0)].focus(); }
});

/* ---------- ngon ngu ---------- */
function fillLangs() {
  const sel = $('lang'); if (!sel) return;
  const codes = Object.keys(I18N);
  sel.innerHTML = '';
  codes.forEach(c => {
    const o = document.createElement('option'); o.value = c; o.textContent = (I18N[c].metadata && I18N[c].metadata.name) || c;
    sel.appendChild(o);
  });
  sel.value = codes.includes(lang()) ? lang() : 'en';
  sel.onchange = () => {
    try { localStorage.setItem('sezoy-lang', sel.value); } catch (e) { }
    applyI18n();
    loadDevices();
    loadMediaTargets();
    renderJob();
    refresh();
  };
}

/* ---------- thiet bi ---------- */
let devicesCache = [];
let selectedId = null;

function devLabel(d) {
  const size = d.size ? (d.size / 1e9).toFixed(2) + ' GB' : '';
  return (d.model || d.id || '').replace(/\s+/g, ' ').trim();
}

async function loadDevices() {
  const [s, v] = await j('GET', '/api/devices');
  const list = $('devlist');
  if (!list) return;
  list.innerHTML = '';
  devicesCache = (v.devices || []);
  if (s >= 400 || devicesCache.length === 0) {
    $('devdetail').textContent = t('devices_empty');
    return;
  }
  devicesCache.forEach(d => {
    const blocked = d.refusal || d.formattable === false;
    const li = document.createElement('li');
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'dev' + (blocked ? ' is-blocked' : '') + (d.id === selectedId ? ' is-active' : '');
    btn.setAttribute('aria-pressed', String(d.id === selectedId));
    btn.innerHTML =
      '<span class="dev-dot" aria-hidden="true"></span>' +
      '<span><span class="dev-name"></span><br><span class="dev-meta"></span></span>';
    btn.querySelector('.dev-name').textContent = devLabel(d);
    btn.querySelector('.dev-meta').textContent =
      (d.headline || (d.path || '')) + (blocked ? ' — ' + t('verdict_impossible') : '');
    btn.addEventListener('click', async () => {
      if (blocked) { $('devdetail').textContent = (d.detail || []).join(' · '); return; }
      selectedId = d.id;
      const [st, sv] = await j('POST', '/api/device/select', { id: d.id });
      show(st, sv);
      if (st < 400) { $('devdetail').textContent = (d.detail || []).join(' · '); loadDevices(); }
    });
    li.appendChild(btn);
    list.appendChild(li);
  });
  if (selectedId) {
    const cur = devicesCache.find(x => x.id === selectedId);
    if (cur) $('devdetail').textContent = (cur.detail || []).join(' · ');
  }
}

$('cfm') && ($('cfm').onclick = async () => {
  const n = ($('cf1').checked ? 1 : 0) + ($('cf2').checked ? 1 : 0);
  const [s] = await j('POST', '/api/device/confirm', { confirmations: n });
  const el = $('cfmsg');
  el.textContent = s >= 400 ? (t('confirm_blocked') + ' (' + s + ')') : t('confirm_ok');
  el.className = 'msg' + (s >= 400 ? ' msg-err' : '');
});

/* ---------- trang thai + quota ---------- */
async function refresh() {
  const [s, v] = await j('GET', '/api/status');
  if (s >= 400) return v;
  stateEl.textContent = t('state_' + (v.state || 'idle')) || v.state || '…';
  stateEl.className = 'pill ' + (v.state === 'configured' ? 'ok' : v.state === 'awaiting_approval' ? 'busy' : '');
  if (codeEl) codeEl.textContent = v.user_code ? (t('user_code') + ' ' + v.user_code) : '';
  if (v.quota) {
    qtext.textContent = t('quota') + ' ' + (v.quota.remaining ?? '?') + '/' + (v.quota.limit ?? '?');
    qbar.max = v.quota.limit || 1;
    qbar.value = v.quota.used || 0;
  } else if (qtext) { qtext.textContent = ''; qbar.value = 0; }
  if (v.verification_uri && $('link')) {
    $('link').innerHTML = '';
    const a = document.createElement('a');
    a.href = v.verification_uri; a.textContent = v.verification_uri; a.target = '_blank'; a.rel = 'noopener';
    $('link').appendChild(a);
  }
  return v;
}

/* ---------- dang nhap ---------- */
let pollTimer = null;
function startPoll() {
  if (pollTimer) clearInterval(pollTimer);
  pollTimer = setInterval(async () => {
    const [s, v] = await j('GET', '/api/auth/device/poll');
    show(s, v); refresh();
    if (s < 400 && v.state && v.state !== 'awaiting_approval') { clearInterval(pollTimer); pollTimer = null; }
  }, 2000);
}
$('dev') && ($('dev').onclick = async () => {
  const [s, v] = await j('POST', '/api/auth/device/begin'); show(s, v);
  if (s < 400 && v.state === 'awaiting_approval') startPoll();
});
$('child') && ($('child').onclick = async () => { const [s, v] = await j('POST', '/api/auth/child', {}); show(s, v); refresh(); });
$('cfg') && ($('cfg').onclick = async () => { const [s, v] = await j('POST', '/api/auth/config'); show(s, v); refresh(); });
$('login') && ($('login').onsubmit = async ev => {
  ev.preventDefault();
  const [s, v] = await j('POST', '/api/auth/login', { account: $('acc').value, password: $('pw').value });
  $('pw').value = ''; show(s, v); refresh();
});

/* ---------- media ---------- */
const mTargetSel = $('mtarget'), mMsg = $('mmsg'), mDetail = $('mdetail');
async function loadMediaTargets() {
  if (!mTargetSel) return;
  const [s, v] = await j('GET', '/api/media/targets');
  mTargetSel.innerHTML = '';
  if (s >= 400) { mMsg.textContent = t('err_prefix') + ' ' + s; return; }
  (v.targets || []).forEach(x => {
    const o = document.createElement('option'); o.value = x.id; o.textContent = x.id; mTargetSel.appendChild(o);
  });
  if (!v.assets_dir) mMsg.textContent = t('media_no_dir');
}
$('mcheck') && ($('mcheck').onclick = async () => {
  mDetail.innerHTML = '';
  const [s, v] = await j('GET', '/api/media/assets?target=' + encodeURIComponent(mTargetSel.value));
  if (s >= 400) {
    mMsg.textContent = (v.error === 'assets_dir_not_set') ? t('media_no_dir')
      : t('err_prefix') + ' ' + s + ' ' + (v.message || v.error || '');
    return;
  }
  mMsg.textContent = (v.ready ? t('media_ready') : t('media_not_ready') + ' (' + v.missing + ')') + ' — ' + v.assets_dir;
  (v.assets || []).forEach(x => {
    const li = document.createElement('li'); li.textContent = x.kind + ' · ' + x.file + ' — ' + x.state; mDetail.appendChild(li);
  });
});

/* ---------- job ---------- */
const jbar = $('jbar'), jtext = $('jtext'), jlog = $('jlog');
let lastJob = null, jTimer = null;
function jobPct(p) { p = Number(p); return isFinite(p) ? Math.max(0, Math.min(100, p)) : 0; }
function renderJob() {
  if (!jtext) return;
  const job = lastJob;
  if (!job) { jtext.textContent = t('job_no_job'); if (jbar) jbar.value = 0; if (jlog) jlog.textContent = ''; return; }
  const st = t('job_stage_' + job.stage), rs = t('job_state_' + job.state);
  jtext.textContent = st + ' — ' + rs + ' ' + jobPct(job.progress).toFixed(1) + '%' + (job.detail ? (' — ' + job.detail) : '');
  if (jbar) jbar.value = jobPct(job.progress);
  if (jlog) jlog.textContent = (job.log || []).slice(-40).join('\n') + (job.error ? ('\n' + t('err_prefix') + ': ' + job.error) : '');
}
function stopJobPoll() { if (jTimer) { clearTimeout(jTimer); jTimer = null; } }
function startJobPoll() { stopJobPoll(); pollJob(); }
async function pollJob() {
  let s = 0, txt = '';
  try { const r = await fetch('/api/job/stream', { headers: H, cache: 'no-store' }); s = r.status; txt = await r.text(); }
  catch (e) { return; }
  if (s >= 400) { if (jtext) jtext.textContent = t('err_prefix') + ' ' + s; return; }
  let v = null;
  txt.split('\n').forEach(l => { if (l.indexOf('data:') === 0) { try { v = JSON.parse(l.slice(5).trim()); } catch (e) { } } });
  if (v) { lastJob = v.job || null; renderJob(); }
  if (!lastJob || lastJob.state !== 'running') { stopJobPoll(); return; }
  jTimer = setTimeout(pollJob, 500);
}
$('jstart') && ($('jstart').onclick = async () => {
  const table = (document.querySelector('input[name=table]:checked') || {}).value || 'mbr';
  const datafs = ($('datafs') && $('datafs').value) || 'exfat';
  const [s, v] = await j('POST', '/api/job/start', { mode: 'cay-file', target: mTargetSel.value, table, datafs });
  if (s >= 400) { if (jtext) jtext.textContent = t('err_prefix') + ' ' + s + ' ' + (v.message || v.error || ''); return; }
  lastJob = v.job || null; renderJob(); startJobPoll();
  selectTab('job');
});
$('jcancel') && ($('jcancel').onclick = async () => {
  const [s, v] = await j('POST', '/api/job/cancel');
  if (s < 400) { lastJob = v.job || null; renderJob(); }
});

/* ---------- khoi tao ---------- */
fillLangs();
applyI18n();
loadDevices();
loadMediaTargets();
refresh().then(v => { if (v && v.state === 'awaiting_approval') startPoll(); });
renderJob();