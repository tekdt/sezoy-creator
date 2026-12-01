/* SEZOY Bootstrap Creator — wizard logic.
   Ảnh hưởng: state 4 buoc, moi buoc "done" khi hop le, "active" moi khi buoc
   truoc done, "locked" khi chua toi. i18n bundle chen o placeholder. */
/*__I18N__*/

const H = { 'X-SEZOY-Request': '1' };
const $ = id => document.getElementById(id);

/* ---------- i18n ---------- */
function lang() { try { return localStorage.getItem('sezoy-lang') || 'en'; } catch (e) { return 'en'; } }
function t(k) {
  const f = (I18N[lang()] && I18N[lang()].translations) || {};
  const b = (I18N.en && I18N.en.translations) || {};
  return f[k] || b[k] || k;
}
function applyI18n(root) {
  (root || document).querySelectorAll('[data-i18n]').forEach(el => { el.textContent = t(el.getAttribute('data-i18n')); });
}

async function j(method, path, body) {
  const opt = { method, headers: { ...H } };
  if (body !== undefined) { opt.headers['Content-Type'] = 'application/json'; opt.body = JSON.stringify(body); }
  const r = await fetch(path, opt);
  let v = null; try { v = await r.json(); } catch (e) { }
  return [r.status, v || {}];
}
function show(s, v) {
  if ($('out')) $('out').textContent = JSON.stringify(v, null, 2);
  if ($('err')) $('err').textContent = s >= 400 ? (t('err_prefix') + ' ' + s + ' ' + (v.message || v.error || '')) : '';
}

/* ---------- state wizard ---------- */
const S = {
  step: 1,
  devices: [],
  selectedId: null,
  selected: null,          // snapshot dia da chon
  confirmed: false,
  mediaOk: false,
  target: null,
  table: 'mbr',
  datafs: 'exfat',
  label: 'SEZOY_DATA',
};

// Buoc xong khi co du dieu kien; buoc 4 khong "done" ma la "active" khi chua chay.
function stepDone(n) {
  if (n === 1) return !!S.selectedId;
  if (n === 2) return S.mediaOk;
  if (n === 3) return S.confirmed;
  return false;
}
// Buoc n "mo" khi moi buoc truoc deu done.
function stepUnlocked(n) {
  for (let k = 1; k < n; k++) if (!stepDone(k)) return false;
  return true;
}

// Theo doi chuyen trang thai de chi tu nhay khi buoc VUA hop le (khong nhay
// lai khi nguoi dung bam Back ve mot buoc da xong tu truoc).
const prevDone = { 1: false, 2: false, 3: false, 4: false };

function renderSteps() {
  const items = [...document.querySelectorAll('.step')];
  items.forEach(li => {
    const n = Number(li.dataset.step);
    let st;
    if (stepDone(n)) st = 'done';
    else if (n === S.step && stepUnlocked(n)) st = 'active';
    else if (stepUnlocked(n)) st = 'pending';       // mo, chua chon
    else st = 'locked';
    li.dataset.state = st;
    li.classList.toggle('is-active', st === 'active');
    li.classList.toggle('is-locked', st === 'locked');
  });
  // pane
  for (let n = 1; n <= 4; n++) {
    const p = $('s' + n); if (p) p.hidden = n !== S.step;
  }
  // ghi chu tung buoc
  $('n1').textContent = S.selected ? (S.selected.headline || '').slice(0, 40) : '';
  $('n2').textContent = S.mediaOk ? (S.target || '') + ' · ' + S.table.toUpperCase() : '';
  $('n3').textContent = S.confirmed ? t('done_ok') : '';
  $('n4').textContent = '';
  // footer
  const done = [1, 2, 3].filter(stepDone).length;
  $('pbar').value = Math.max(1, S.step);
  $('pnote').textContent = t('step_of').replace('{n}', S.step).replace('{total}', 4);
  $('back').disabled = S.step <= 1;
  const nextBtn = $('next');
  const canNext = S.step < 4 && stepDone(S.step);
  nextBtn.disabled = !canNext;
  nextBtn.hidden = S.step >= 4;
  // tong hop xac nhan
  if (S.step === 3) renderSummary();
  void done;

  // buoc vua hop le => sang buoc ke tiep (giu 420ms de thay dau ✓ xanh)
  let adv = 0;
  for (let n = 1; n <= 3; n++) {
    const d = stepDone(n);
    if (d && !prevDone[n] && n === S.step) adv = n + 1;
    prevDone[n] = d;
  }
  if (adv) setTimeout(() => { if (S.step === adv - 1 && stepDone(adv - 1)) goStep(adv); }, 420);
}

function renderSummary() {
  const el = $('csum'); if (!el) return;
  const d = S.selected || {};
  el.innerHTML =
    '<b>' + t('summary_drive') + ':</b> ' + (d.headline || S.selectedId || '—') + '<br>' +
    '<b>' + t('summary_table') + ':</b> ' + S.table.toUpperCase() + ' · ' +
    '<b>' + t('summary_fs') + ':</b> ' + S.datafs + ' · ' +
    '<b>' + t('summary_label') + ':</b> ' + S.label + '<br>' +
    '<b>' + t('summary_target') + ':</b> ' + (S.target || '—');
}

function goStep(n) {
  if (n < 1 || n > 4) return;
  if (n > S.step && !stepUnlocked(n)) return;
  S.step = n;
  renderSteps();
}

/* ---------- buoc 1: dia ---------- */
async function loadDevices() {
  const [s, v] = await j('GET', '/api/devices');
  const list = $('devlist'); if (!list) return;
  list.innerHTML = '';
  S.devices = v.devices || [];
  if (s >= 400 || S.devices.length === 0) { $('devsum').textContent = t('devices_empty'); return; }
  $('devsum').textContent = t('devices_count').replace('{n}', S.devices.length);
  S.devices.forEach(d => {
    const blocked = d.refusal || d.formattable === false;
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'dev' + (blocked ? ' is-blocked' : '') + (d.id === S.selectedId ? ' is-active' : '');
    btn.setAttribute('aria-pressed', String(d.id === S.selectedId));
    btn.innerHTML = '<span class="dev-dot" aria-hidden="true"></span><span><span class="dev-name"></span><br><span class="dev-meta"></span></span>';
    btn.querySelector('.dev-name').textContent = (d.model || d.id || '').replace(/\s+/g, ' ').trim();
    btn.querySelector('.dev-meta').textContent = (d.headline || d.path || '') + (blocked ? ' — ' + t('verdict_impossible') : '');
    btn.addEventListener('click', async () => {
      if (blocked) { $('devdetail').textContent = (d.detail || []).join(' · '); return; }
      const [st, sv] = await j('POST', '/api/device/select', { id: d.id });
      if (st >= 400) { $('devdetail').textContent = t('err_prefix') + ' ' + st + ' ' + (sv.message || sv.error || ''); return; }
      S.selectedId = d.id;
      S.selected = sv.selected || d;
      S.confirmed = false;
      $('devdetail').textContent = (d.detail || []).join(' · ');
      loadDevices(); renderSteps();
    });
    const li = document.createElement('li'); li.appendChild(btn); list.appendChild(li);
  });
  if (S.selectedId) { const cur = S.devices.find(x => x.id === S.selectedId); if (cur) $('devdetail').textContent = (cur.detail || []).join(' · '); }
  renderSteps();
}

/* ---------- buoc 2: media ---------- */
async function loadMediaTargets() {
  const sel = $('mtarget'); if (!sel) return;
  const [s, v] = await j('GET', '/api/media/targets');
  sel.innerHTML = '';
  if (s >= 400) { $('mmsg').textContent = t('err_prefix') + ' ' + s; return; }
  (v.targets || []).forEach(x => { const o = document.createElement('option'); o.value = x.id; o.textContent = x.id; sel.appendChild(o); });
  if (!S.target && (v.targets || []).length) { S.target = sel.value; }
  if (!v.assets_dir) $('mmsg').textContent = t('media_no_dir');
  sel.onchange = () => { S.target = sel.value; S.mediaOk = false; renderSteps(); };
}
function wireStep2() {
  document.querySelectorAll('input[name=table]').forEach(r => r.addEventListener('change', () => {
    S.table = (document.querySelector('input[name=table]:checked') || {}).value || 'mbr';
    S.mediaOk = false; renderSteps();
  }));
  $('datafs').addEventListener('change', () => { S.datafs = $('datafs').value; });
  $('label').addEventListener('input', () => { S.label = $('label').value || 'SEZOY_DATA'; });
  $('mcheck').addEventListener('click', async () => {
    $('mdetail').innerHTML = '';
    const [s, v] = await j('GET', '/api/media/assets?target=' + encodeURIComponent($('mtarget').value));
    S.target = $('mtarget').value;
    if (s >= 400) {
      S.mediaOk = false; renderSteps();
      $('mmsg').textContent = (v.error === 'assets_dir_not_set') ? t('media_no_dir') : t('err_prefix') + ' ' + s + ' ' + (v.message || v.error || '');
      return;
    }
    if (v.ready) { S.mediaOk = true; $('mmsg').textContent = t('media_ready') + ' — ' + v.assets_dir; }
    else { S.mediaOk = false; $('mmsg').textContent = t('media_not_ready') + ' (' + v.missing + ') — ' + v.assets_dir; }
    (v.assets || []).forEach(x => { const li = document.createElement('li'); li.textContent = x.kind + ' · ' + x.file + ' — ' + x.state; $('mdetail').appendChild(li); });
    renderSteps();
  });
}

/* ---------- buoc 3: xac nhan ---------- */
function wireStep3() {
  const upd = () => {
    const need = (S.selected && S.selected.headline && /xoá|xoa|eras/i.test(S.selected.headline)) ? 2 : 1;
    const have = ($('cf1').checked ? 1 : 0) + ($('cf2').checked ? 1 : 0);
    const cf2 = $('cf2');
    cf2.disabled = false;
    const [s, v] = [0, null]; void s; void v;
    if (have >= need) {
      // khong tu goi confirm; bat nut Next khi da tich du
      S.confirmed = have >= 2 || ($('cf1').checked && need === 1);
    } else {
      S.confirmed = false;
    }
    // voi dia Destructive, uu tien bat buoc ca 2; voi NonDestructive, 1 la du
    if (need === 2) S.confirmed = $('cf1').checked && $('cf2').checked;
    renderSteps();
  };
  $('cf1').addEventListener('change', upd);
  $('cf2').addEventListener('change', upd);
}

/* ---------- buoc 4: tao ---------- */
const jbar = () => $('jbar'), jtext = () => $('jtext'), jlog = () => $('jlog');
let lastJob = null, jTimer = null;
function jobPct(p) { p = Number(p); return isFinite(p) ? Math.max(0, Math.min(100, p)) : 0; }
function renderJob() {
  if (!jtext()) return;
  const job = lastJob;
  if (!job) { jtext().textContent = t('job_no_job'); jbar().value = 0; jlog().textContent = ''; return; }
  const st = t('job_stage_' + job.stage), rs = t('job_state_' + job.state);
  jtext().textContent = st + ' — ' + rs + ' ' + jobPct(job.progress).toFixed(1) + '%' + (job.detail ? (' — ' + job.detail) : '');
  jbar().value = jobPct(job.progress);
  jlog().textContent = (job.log || []).slice(-40).join('\n') + (job.error ? ('\n' + t('err_prefix') + ': ' + job.error) : '');
  // buoc 4 "done" khi job xong => 4 xanh
  const st4 = document.querySelector('.step[data-step="4"]');
  if (st4) {
    if (lastJob && lastJob.state === 'done') st4.dataset.state = 'done';
    else if (lastJob && lastJob.state === 'running') st4.dataset.state = 'active';
  }
}
function stopJobPoll() { if (jTimer) { clearTimeout(jTimer); jTimer = null; } }
function startJobPoll() { stopJobPoll(); pollJob(); }
async function pollJob() {
  let s = 0, txt = '';
  try { const r = await fetch('/api/job/stream', { headers: H, cache: 'no-store' }); s = r.status; txt = await r.text(); } catch (e) { return; }
  if (s >= 400) { if (jtext()) jtext().textContent = t('err_prefix') + ' ' + s; return; }
  let v = null;
  txt.split('\n').forEach(l => { if (l.indexOf('data:') === 0) { try { v = JSON.parse(l.slice(5).trim()); } catch (e) { } } });
  if (v) { lastJob = v.job || null; renderJob(); }
  if (!lastJob || lastJob.state !== 'running') { stopJobPoll(); return; }
  jTimer = setTimeout(pollJob, 500);
}
function wireStep4() {
  $('jstart') && ($('jstart').onclick = async () => {
    const [s, v] = await j('POST', '/api/job/start', { mode: 'cay-file', target: $('mtarget').value });
    if (s >= 400) { jtext().textContent = t('err_prefix') + ' ' + s + ' ' + (v.message || v.error || ''); return; }
    lastJob = v.job || null; renderJob(); startJobPoll();
  });
  $('jcancel') && ($('jcancel').onclick = async () => { const [s, v] = await j('POST', '/api/job/cancel'); if (s < 400) { lastJob = v.job || null; renderJob(); } });
}

/* ---------- tai khoan (trong details) ---------- */
function wireAccount() {
  let pollTimer = null;
  const refresh = async () => {
    const [s, v] = await j('GET', '/api/status');
    if (s >= 400) return v;
    $('state').textContent = t('state_' + (v.state || 'idle')) || v.state || '…';
    $('state').className = 'pill ' + (v.state === 'configured' ? 'ok' : v.state === 'awaiting_approval' ? 'busy' : '');
    if (v.quota) { $('qtext').textContent = t('quota') + ' ' + (v.quota.remaining ?? '?') + '/' + (v.quota.limit ?? '?'); $('qbar').max = v.quota.limit || 1; $('qbar').value = v.quota.used || 0; }
    if (v.verification_uri && $('link')) { $('link').textContent = v.verification_uri; }
    return v;
  };
  S.refresh = refresh;
  $('dev') && ($('dev').onclick = async () => {
    const [s, v] = await j('POST', '/api/auth/device/begin'); show(s, v);
    if (s < 400 && v.state === 'awaiting_approval') {
      if (pollTimer) clearInterval(pollTimer);
      pollTimer = setInterval(async () => { const [s2, v2] = await j('GET', '/api/auth/device/poll'); show(s2, v2); refresh(); if (s2 < 400 && v2.state && v2.state !== 'awaiting_approval') { clearInterval(pollTimer); pollTimer = null; } }, 2000);
    }
  });
  $('child') && ($('child').onclick = async () => { const [s, v] = await j('POST', '/api/auth/child', {}); show(s, v); refresh(); });
  $('cfg') && ($('cfg').onclick = async () => { const [s, v] = await j('POST', '/api/auth/config'); show(s, v); refresh(); });
  $('login') && ($('login').onsubmit = async ev => { ev.preventDefault(); const [s, v] = await j('POST', '/api/auth/login', { account: $('acc').value, password: $('pw').value }); $('pw').value = ''; show(s, v); refresh(); });
  refresh();
}

/* ---------- ngon ngu ---------- */
function fillLangs() {
  const sel = $('lang'); if (!sel) return;
  const codes = Object.keys(I18N);
  sel.innerHTML = '';
  codes.forEach(c => { const o = document.createElement('option'); o.value = c; o.textContent = (I18N[c].metadata && I18N[c].metadata.name) || c; sel.appendChild(o); });
  sel.value = codes.includes(lang()) ? lang() : 'en';
  sel.onchange = () => { try { localStorage.setItem('sezoy-lang', sel.value); } catch (e) { } applyI18n(); renderSteps(); if (S.refresh) S.refresh(); };
}

/* ---------- dieu huong ---------- */
$('next') && ($('next').onclick = () => { if (stepDone(S.step)) goStep(S.step + 1); });
$('back') && ($('back').onclick = () => goStep(S.step - 1));

/* ---------- khoi tao ---------- */
fillLangs();
applyI18n();
wireStep2();
wireStep3();
wireStep4();
wireAccount();
loadDevices();
loadMediaTargets();
renderSteps();
renderJob();  // buoc 4 chua chay job => "no job yet" thay vi de trong