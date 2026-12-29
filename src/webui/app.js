/* SEZOY Bootstrap Creator — wizard logic.
   Ảnh hưởng: state 4 buoc, moi buoc "done" khi hop le, "active" moi khi buoc
   truoc done, "locked" khi chua toi. i18n bundle chen o placeholder. */
/*__I18N__*/

const H = { 'X-SEZOY-Request': '1' };
const $ = id => document.getElementById(id);

/* ---------- man hinh dang nhap (chan dau) ---------- */
let authState = 'idle';

// Hien man hinh login khi CHUA dang nhap; chi khi da co parent token
// (have_parent_token tro di) moi hien wizard. Chua dang nhap thi khong lo
// buoc nao cua wizard (steps/dia/Back/Next deu nam trong #main da bi an).
// `signedIn` la HAM doc `authState` moi lan goi. Truoc day no chi la
// bien `const` CUC BO trong `renderAuth`, nen `refreshStatus` goi `signedIn`
// ngay sau dang nhap bi ReferenceError → khong tai duoc danh sach child token.
function isSignedIn() {
  return ['have_parent_token', 'have_child_token', 'configured'].includes(authState);
}
function renderAuth() {
  const needLogin = !isSignedIn();
  const a = $('auth'), m = $('main');
  if (a) a.hidden = !needLogin;
  if (m) m.hidden = needLogin;
  if (needLogin) syncSaveToggle();
}

// Toggle luu: bat => hien canh bao ghi dia.
function syncSaveToggle() {
  const cb = $('auth-save'); if (!cb) return;
  const warn = $('auth-warn');
  if (warn) warn.hidden = !cb.checked;
}
function wireAuth() {
  const tab = (id, pane) => {
    $('tab-acc') && ($('tab-acc').onclick = () => switchTab('acc'));
    $('tab-tok') && ($('tab-tok').onclick = () => switchTab('tok'));
  };
  window.switchTab = which => {
    const acc = which === 'acc';
    $('tab-acc').classList.toggle('is-active', acc);
    $('tab-tok').classList.toggle('is-active', !acc);
    $('tab-acc').setAttribute('aria-selected', String(acc));
    $('tab-tok').setAttribute('aria-selected', String(!acc));
    $('pane-acc').hidden = !acc;
    $('pane-tok').hidden = acc;
  };
  tab();
  const sv = $('auth-save');
  if (sv) {
    // Lua chon luu phien la PREFERENCE cua nguoi dung: tick TRUOC khi dang
    // nhap la binh thuong, khong goi API o day (chua co phien de luu nen
    // server dung la phai tu choi). Co luu hay khong quyet dinh luc dang
    // nhap thanh cong: flag duoc gui kem request /api/auth/login|parent va
    // server moi ghi phien da ma hoa sau khi xac thuc xong.
    try { sv.checked = localStorage.getItem('sezoy-remember') === '1'; } catch (e) { }
    syncSaveToggle();
    sv.addEventListener('change', () => {
      syncSaveToggle();
      try { localStorage.setItem('sezoy-remember', sv.checked ? '1' : '0'); } catch (e) { }
    });
  }
  let authBusy = false;
  const setAuthBusy = (btn, on) => {
    authBusy = on;
    const root = $('auth'); if (!root) return;
    root.querySelectorAll('button, input').forEach(el => {
      if (on) {
        if (el.dataset.busyPrev === undefined) el.dataset.busyPrev = el.disabled ? '1' : '0';
        el.disabled = true;
        el.removeAttribute('aria-busy');
      } else if (el.dataset.busyPrev !== undefined) {
        el.disabled = el.dataset.busyPrev === '1';
        delete el.dataset.busyPrev;
      }
    });
    if (!btn) return;
    btn.classList.toggle('is-loading', on);
    if (on) {
      btn.setAttribute('aria-busy', 'true');
      btn.textContent = t('btn_login_pending');
    } else {
      btn.removeAttribute('aria-busy');
      const k = btn.getAttribute('data-i18n');
      if (k) btn.textContent = t(k);
    }
  };
  const submit = async (path, payload, clearId, btn) => {
    if (authBusy) return;
    $('auth-msg').textContent = '';
    setAuthBusy(btn, true);
    let s = 0, v = null;
    try { [s, v] = await j('POST', path, payload); }
    finally { setAuthBusy(btn, false); }
    if (clearId && $(clearId)) $(clearId).value = '';
    if (isFail(s)) { $('auth-msg').textContent = errLine(s, v); return; }
    await refreshStatus();
  };
  const submitBtn = form => (form && form.querySelector('button[type=submit]')) || null;
  $('facc') && ($('facc').onsubmit = ev => {
    ev.preventDefault();
    submit('/api/auth/login', { account: $('auth-acc').value, password: $('auth-pw').value, slug: $('auth-slug') ? $('auth-slug').value.trim() : '', save: $('auth-save').checked }, 'auth-pw', submitBtn($('facc')));
  });
  // Tab parent token: doi truc tiep parent_token -> child -> (config o buoc sau).
  // Dung /api/auth/login voi token? Khong: token la parent san. Ta goi y qua
  // /api/session (khong co route rieng) — thay vao do dung /api/auth/child sau
  // khi dat parent: hien tai API chua nhan parent truc tiep tu HTTP, nen tab
  // token dung cung co che device/child o phan Account.
  $('ftok') && ($('ftok').onsubmit = ev => {
    ev.preventDefault();
    submit('/api/auth/parent', { token: $('auth-tok').value, save: $('auth-save').checked }, 'auth-tok', submitBtn($('ftok')));
  });
}

// Trang thai dung chung tu /api/status (khong lo token).
async function refreshStatus() {
  const [s, v] = await j('GET', '/api/status');
  if (isFail(s)) return v;
  authState = v.state || 'idle';
  $('state').textContent = t('state_' + authState) || authState || '…';
  // CH-1434: pill "ok" (xanh) khi da dang nhap (bat ky state nao trong isSignedIn),
  // "busy" (vang) khi dang cho duyet, con lai (xam) khi chua dang nhap.
  $('state').className = 'pill ' + (isSignedIn() ? 'ok' : authState === 'awaiting_approval' ? 'busy' : '');
  if (v.quota) { $('qtext').textContent = t('quota') + ' ' + (v.quota.remaining ?? '?') + '/' + (v.quota.limit ?? '?'); $('qbar').max = v.quota.limit || 1; $('qbar').value = v.quota.used || 0; }
  if (v.verification_uri && $('link')) { $('link').textContent = v.verification_uri; }
  // CH-1434: an menu Account khi chua dang nhap (chi hien khi da co token).
  const acctMenu = document.querySelector('.acct-menu');
  if (acctMenu) acctMenu.hidden = !isSignedIn();
  renderAuth();
  // ngay khi đã đăng nhập, tải MỘT lần danh sách child token
  // (kèm trạng thái bind + quota) để đổ dropdown bước 4 và hiện số thiết
  // bị còn tạo được trong menu Account — không chờ tới lúc ghi đĩa.
  if (isSignedIn()) {
    void loadChildTokens();
    startDevPoll();
  } else {
    stopDevPoll();
  }
  return v;
}

/* ---------- danh sach child token ---------- */
let childTokensLoaded = [];
function fillChildOptions(list, prev) {
  const sel = $('childsel'); if (!sel) return;
  sel.innerHTML = '';
  const mk = (val, text) => {
    const o = document.createElement('option');
    o.value = val; o.textContent = text;
    sel.appendChild(o);
    return o;
  };
  // Mac dinh: tao child token MOI cho lan ghi nay.
  mk('new', t('child_token_new'));
  list.forEach(tok => {
    if (tok.status === 'revoked') return;
    // `reusable` do server tinh: co secret trong kho may (hoac SaaS tra kem)
    // thi moi ghi media duoc. Token cu chi con hash phia SaaS phai bi danh
    // dau NGAY trong dropdown thay vi de nguoi dung bam Create roi moi loi.
    // Server cu khong co truong nay ⇒ coi nhu dung duoc (tuong thich nguoc).
    const usable = tok.reusable !== false;
    const text = tok.id + (tok.label ? ' · ' + tok.label : '')
      + (tok.bound ? ' (' + t('child_bound') + ')' : '')
      + (usable ? '' : ' · ' + t('child_token_no_secret'));
    const o = mk(tok.id, text);
    if (!usable) { o.disabled = true; o.dataset.unavailable = '1'; }
  });
  const keep = [...sel.options].find(o => o.value === prev && !o.disabled);
  sel.value = keep ? prev : 'new';
}
async function loadChildTokens(opts) {
  const silent = !!(opts && opts.silent);
  const sel = $('childsel'); if (!sel) return;
  if (childTokensLoading) return;
  const prev = sel.value || 'new';
  childTokensLoading = true;
  let s = 0, v = null;
  try {
    [s, v] = await j('GET', '/api/auth/child-tokens');
  } finally {
    childTokensLoading = false;
  }
  if (isFail(s)) {
    if (s === 401) { stopRemotePoll(); void refreshStatus(); }
    // KHONG nuot loi. Truoc day cho nay `return` im lang nen dropdown
    // rong ma khong ai biet vi sao; nguoi dung chi thay nut Tao bao
    // "Unexpected state. Refresh and try again." (409 `wrong_state` khi engine
    // thieu parent token). Hien dung ma loi de biet can dang nhap lai.
    fillChildOptions(childTokensLoaded, prev);
    const msg = errLine(s, v);
    if (!silent && $('childmsg')) $('childmsg').textContent = msg;
    if ($('remote-msg')) $('remote-msg').textContent = msg;
    if (!silent) show(s, v);
    return;
  }
  if ($('remote-msg')) $('remote-msg').textContent = '';
  childTokensLoaded = v.child_tokens || [];
  if (v.quota) {
    $('qtext').textContent = t('quota') + ' ' + (v.quota.remaining ?? '?') + '/' + (v.quota.limit ?? '?');
    $('qbar').max = v.quota.limit || 1; $('qbar').value = v.quota.used || 0;
  }
  fillChildOptions(childTokensLoaded, prev);
  // Bao so token KHONG dung lai duoc tren may nay (thieu secret) ngay tren
  // buoc 4, khong de chi hien sau khi bam Create.
  const unavailable = childTokensLoaded.filter(t => t.status !== 'revoked' && t.reusable === false).length;
  const cm = $('childmsg');
  if (cm) {
    cm.textContent = unavailable
      ? t('child_token_some_unavailable').replace('{n}', unavailable)
      : '';
  }
  renderRemote();
}

/* ---------- tab Remote: MOT luoi the may khach ---------- */
// Moi the vua hien trang thai vua la diem ket noi (khong con danh sach
// tom tat o tren + danh sach o duoi). Du lieu dung `childTokensLoaded`
// (SaaS qua /api/auth/child-tokens, co hop nhat trang thai online tu
// binary qua connector discovery o httpview). Tab tu lam moi dinh ky
// khi dang mo (30-45s ngau nhien moi lan); trang thai "dang ket noi" lay
// tu binary neu co, khong tu bia. Creator khong bat nguoi dung nhap dia
// chi server: SaaS/binary tu discovery.
function remotePollDelayMs() { return 30000 + Math.floor(Math.random() * 15000); }
const REMOTE_ONLINE_MS = 5 * 60 * 1000;
let remotePollTimer = null;
let remoteTabOpen = false;
let childTokensLoading = false;
// Connect dang thuc hien theo child_token_id — render lai khong duoc
// nhan doi lan xin ticket; ket qua ve tre van hien loi/dich dung the.
const remoteConnecting = new Set();

function remoteOnline(tok) {
  if (!tok || tok.status === 'revoked') return false;
  if (tok.online === true) return true;
  const raw = tok.last_seen_at || '';
  if (!raw) return false;
  const ts = Date.parse(raw);
  if (isNaN(ts)) return false;
  return (Date.now() - ts) <= REMOTE_ONLINE_MS;
}
// San sang remote tach khoi online: chi khi binary bao remote_ready (poll
// lenh da xac thuc o WinPE/Windows full) moi bat nut Connect. Cham xanh
// van theo remoteOnline (online tu nhip bootloader dau tien).
function remoteReady(tok) {
  return !!tok && tok.status !== 'revoked' && tok.remote_ready === true;
}
function remoteSeenText(tok) {
  const raw = tok.last_seen_at || '';
  if (!raw) return t('remote_never_seen');
  const d = new Date(raw);
  if (isNaN(d.getTime())) return raw;
  return d.toLocaleString(lang());
}
function remoteRank(tok) {
  if (tok.status === 'revoked') return 3;
  if (remoteOnline(tok)) return 0;
  return tok.bound ? 1 : 2;
}
function renderRemote() {
  const grid = $('remote-grid'); if (!grid) return;
  grid.innerHTML = '';
  const toks = (childTokensLoaded || []).slice().sort((a, b) => {
    const dr = remoteRank(a) - remoteRank(b);
    if (dr !== 0) return dr;
    const ta = Date.parse(a.last_seen_at || '') || 0;
    const tb = Date.parse(b.last_seen_at || '') || 0;
    return tb - ta;
  });
  const online = toks.filter(remoteOnline).length;
  const badge = $('remote-count');
  if (badge) { badge.hidden = online === 0; badge.textContent = String(online); }
  const upd = $('remote-updated');
  if (upd) upd.textContent = t('remote_updated') + ' ' + new Date().toLocaleTimeString();
  if (!toks.length) {
    const li = document.createElement('li');
    li.className = 'remote-empty';
    const ttl = document.createElement('p');
    ttl.className = 'remote-empty-title';
    ttl.textContent = t('remote_empty');
    const hint = document.createElement('p');
    hint.className = 'muted small';
    hint.textContent = t('remote_empty_hint');
    li.appendChild(ttl); li.appendChild(hint);
    grid.appendChild(li);
    return;
  }
  toks.forEach(tok => {
    const on = remoteOnline(tok);
    const revoked = tok.status === 'revoked';
    const li = document.createElement('li');
    li.className = 'remote-card';
    li.dataset.state = revoked ? 'revoked' : on ? 'online' : 'offline';
    const head = document.createElement('div');
    head.className = 'remote-card-head';
    const dot = document.createElement('span');
    dot.className = 'remote-dot';
    dot.setAttribute('aria-hidden', 'true');
    const name = document.createElement('span');
    name.className = 'remote-name';
    name.title = tok.label || tok.id;
    name.textContent = tok.label || tok.id;
    const st = document.createElement('span');
    st.className = 'remote-state';
    st.textContent = revoked ? t('remote_status_revoked') : (!on ? t('remote_offline') : (remoteReady(tok) ? t('remote_connected') : t('remote_not_ready')));
    head.appendChild(dot); head.appendChild(name); head.appendChild(st);
    const meta = document.createElement('div');
    meta.className = 'remote-meta';
    const seen = document.createElement('span');
    seen.textContent = t('remote_last_seen') + ': ' + remoteSeenText(tok);
    const idEl = document.createElement('span');
    idEl.className = 'remote-id';
    idEl.title = tok.id;
    idEl.textContent = tok.id;
    meta.appendChild(seen); meta.appendChild(idEl);
    if (tok.bound) {
      const b = document.createElement('span');
      b.textContent = t('child_bound');
      meta.appendChild(b);
    }
    const foot = document.createElement('div');
    foot.className = 'remote-card-foot';
    const conn = document.createElement('button');
    conn.type = 'button';
    conn.className = 'btn remote-connect';
    const busy = remoteConnecting.has(tok.id);
    conn.disabled = revoked || busy || !remoteReady(tok);
    conn.textContent = busy ? t('remote_connecting') : t('remote_connect');
    conn.setAttribute('aria-label', t('remote_connect') + ': ' + (tok.label || tok.id));
    conn.addEventListener('click', () => void connectRemote(tok.id, conn));
    const copy = document.createElement('button');
    copy.type = 'button';
    copy.className = 'btn btn-quiet remote-copy';
    copy.textContent = t('remote_copy_id');
    copy.addEventListener('click', async () => {
      try {
        if (navigator.clipboard && navigator.clipboard.writeText) {
          await navigator.clipboard.writeText(tok.id);
        } else {
          const ta = document.createElement('textarea');
          ta.value = tok.id; document.body.appendChild(ta);
          ta.select(); document.execCommand('copy'); ta.remove();
        }
        copy.textContent = t('remote_copied');
        setTimeout(() => { copy.textContent = t('remote_copy_id'); }, 1500);
      } catch (e) { /* khong doi text: khong bao thanh cong gia */ }
    });
    foot.appendChild(conn); foot.appendChild(copy);
    li.appendChild(head); li.appendChild(meta); li.appendChild(foot);
    grid.appendChild(li);
  });
}
/* Nut Connect tren the: goi binary phia server qua
   POST /api/auth/vnc-ticket (binary verify parent_token +
   child_token_id, khoi phat consent va cap viewer-token hep mot may),
   roi mo trang viewer do binary phuc vu. Ticket bridge, parent token
   va MAC KHONG di xuong browser: route chi tra URL viewer tuyet doi
   tren origin binary (engine gan origin discovery vao duong tuong doi
   binary cap). Chua co consent thi hien cho, bam lai se hoi tiep.
   Loi hien o #remote-msg, khong nuot. */
async function connectRemote(childTokenId, btn) {
  if (!childTokenId || remoteConnecting.has(childTokenId)) return;
  const tok = (childTokensLoaded || []).find(x => x.id === childTokenId);
  if (tok && !remoteReady(tok)) return;
  remoteConnecting.add(childTokenId);
  if (btn) { btn.disabled = true; btn.textContent = t('remote_connecting'); }
  const msg = $('remote-msg');
  if (msg) msg.textContent = '';
  try {
    const [s, v] = await j('POST', '/api/auth/vnc-ticket', { child_token_id: childTokenId });
    if (isFail(s)) {
      if (s === 401) { stopRemotePoll(); void refreshStatus(); }
      if (msg) msg.textContent = errLine(s, v);
      return;
    }
    if (v && v.status === 'consent_pending') {
      if (msg) msg.textContent = t('remote_waiting_consent');
      return;
    }
    const relUrl = v && (v.viewer_url || v.url);
    if (!relUrl) {
      if (msg) msg.textContent = t('remote_connect_no_url');
      return;
    }
    const url = new URL(relUrl, window.location.href).toString();
    window.open(url, '_blank', 'noopener');
  } catch (e) {
    if (msg) msg.textContent = String((e && e.message) || e);
  } finally {
    remoteConnecting.delete(childTokenId);
    renderRemote();
  }
}
function stopRemotePoll() {
  if (remotePollTimer) { clearTimeout(remotePollTimer); remotePollTimer = null; }
}
function startRemotePoll() {
  stopRemotePoll();
  if (!remoteTabOpen || !isSignedIn()) return;
  remotePollTimer = setTimeout(async () => {
    remotePollTimer = null;
    if (!remoteTabOpen || !isSignedIn()) return;
    await loadChildTokens({ silent: true });
    startRemotePoll();
  }, remotePollDelayMs());
}
function wireRemoteTabs() {
  const create = $('apptab-create'), remote = $('apptab-remote');
  if (!create || !remote) return;
  const show = which => {
    const isRemote = which === 'remote';
    create.classList.toggle('is-active', !isRemote);
    remote.classList.toggle('is-active', isRemote);
    create.setAttribute('aria-selected', String(!isRemote));
    remote.setAttribute('aria-selected', String(isRemote));
    $('apppane-create').hidden = isRemote;
    $('apppane-remote').hidden = !isRemote;
    remoteTabOpen = isRemote;
    if (isRemote) {
      renderRemote();
      if (isSignedIn()) {
        void loadChildTokens({ silent: true });
        startRemotePoll();
      }
    } else {
      stopRemotePoll();
    }
  };
  create.addEventListener('click', () => show('create'));
  remote.addEventListener('click', () => show('remote'));
  [create, remote].forEach((btn, i, arr) => btn.addEventListener('keydown', ev => {
    if (ev.key !== 'ArrowRight' && ev.key !== 'ArrowLeft') return;
    ev.preventDefault();
    const next = arr[(i + (ev.key === 'ArrowRight' ? 1 : arr.length - 1)) % arr.length];
    next.focus(); next.click();
  }));
  const refresh = $('remote-refresh');
  if (refresh) refresh.addEventListener('click', async () => {
    await loadChildTokens();
    renderRemote();
  });
  document.addEventListener('visibilitychange', () => {
    if (document.hidden) {
      stopRemotePoll();
      stopDevPoll();
    } else {
      if (isSignedIn()) {
        void loadDevices({ silent: true });
        startDevPoll();
      }
      if (remoteTabOpen && isSignedIn()) {
        void loadChildTokens({ silent: true });
        startRemotePoll();
      }
    }
  });
  renderRemote();
}

/* ---------- i18n ---------- */
function lang() { try { return localStorage.getItem('sezoy-lang') || 'en'; } catch (e) { return 'en'; } }
function t(k, fallback) {
  const f = (I18N[lang()] && I18N[lang()].translations) || {};
  const b = (I18N.en && I18N.en.translations) || {};
  return f[k] || b[k] || (fallback !== undefined ? fallback : k);
}
function applyI18n(root) {
  (root || document).querySelectorAll('[data-i18n]').forEach(el => {
    if (el.classList && el.classList.contains('is-loading')) return;
    el.textContent = t(el.getAttribute('data-i18n'));
  });
}

async function j(method, path, body) {
  const opt = { method, headers: { ...H } };
  if (body !== undefined) { opt.headers['Content-Type'] = 'application/json'; opt.body = JSON.stringify(body); }
  let r;
  try {
    r = await fetch(path, opt);
  } catch (e) {
    // fetch reject (server tat/mat mang): tra loi co thong diep, KHONG de
    // handler async nem loi roi bo trong #jtext.
    return [0, { error: 'network', message: String((e && e.message) || e) }];
  }
  let v = null; try { v = await r.json(); } catch (e) { }
  // Response rong/khong phai JSON: van phai co mot cau loi doc duoc.
  if (!v || typeof v !== 'object') {
    v = { error: 'http', message: 'HTTP ' + r.status + (r.statusText ? ' ' + r.statusText : '') };
  }
  return [r.status, v];
}
// Loi API hien thi theo MA on dinh (`error`), dich bang khoa `err_<code>`
// o tung LOCALES. Khong dich duoc thi dung `message` tieng Anh cua server,
// cuoi cung la cau "Unknown error." — khong bao gio tra chuoi rong.
function errText(v) {
  const code = v && v.error;
  if (code) {
    const k = 'err_' + code;
    const f = (I18N[lang()] && I18N[lang()].translations) || {};
    const b = (I18N.en && I18N.en.translations) || {};
    if (f[k] || b[k]) return t(k);
  }
  const m = (v && (v.message || v.error)) || '';
  return m || t('err_unknown');
}
function errLine(s, v) {
  const m = errText(v);
  return [t('err_prefix'), s > 0 ? String(s) : '', m].filter(Boolean).join(' ');
}
// Thanh cong la 2xx; status 0 = fetch reject (server tat/mat mang) cung la loi.
function isFail(s) { return !(s >= 200 && s < 300); }
function show(s, v) {
  // khong con khoi JSON tho (#out da bo khoi HTML cung nut doi
  // child token) — chi hien cau loi dich theo ma loi khi co loi.
  if ($('err')) $('err').textContent = isFail(s) ? errLine(s, v) : '';
}

/* ---------- state wizard ---------- */
const S = {
  step: 1,
  devices: [],
  selectedId: null,
  selected: null,          // snapshot dia da chon
  confirmed: false,
  mediaOk: false,
  arch: 'x86_64',          // media DA ARCH: arch -> target đa năng (UEFI+SB; grub.cfg tự rẽ nhánh)
  targets: [],             // [{id, arch, firmware, secure_boot}] từ /api/media/targets
  assetsDir: null,         // null khi serve không có --assets-dir
  table: 'mbr',
  datafs: 'exfat',
  label: 'SEZOY_DATA',
};

// Chọn target đa năng theo arch: UEFI + Secure Boot On, để ESP có shim cho cả
// hai trạng thái SB (grub.cfg rẽ nhánh lúc chạy theo $shim_lock) và nhánh BIOS
// (linux16 ipxe.lkrn). Đây là MỘT media cho mọi firmware, không phải bắt chọn.
function targetFor(arch) {
  const pat = arch === 'aarch64' ? /^aarch64-uefi-sb$/ : /^x86_64-uefi-sb$/;
  const hit = S.targets.find(x => pat.test(x.id));
  return hit ? hit.id : null;
}

// Buoc xong khi co du dieu kien; buoc 4 "done" khi job gan nhat da hoan tat
// (ke ca sau khi F5 khoi phuc job), con khi dang chay thi la "active".
function stepDone(n) {
  if (n === 1) return !!S.selectedId;
  if (n === 2) return S.mediaOk;
  if (n === 3) return S.confirmed;
  return !!(lastJob && lastJob.state === 'done');
}
// Buoc n "mo" khi moi buoc truoc deu done.
function stepUnlocked(n) {
  for (let k = 1; k < n; k++) if (!stepDone(k)) return false;
  return true;
}

// khong con tu nhay buoc — nut Next (chi sang khi buoc hien tai
// done) la duong tien duy nhat; renderSteps chi ve lai trang thai.
// Dia he thong (sidecar) tu nhan dien cau truc — chi hien mot
// lựa chọn duy nhất (khóa radio, hiện nhãn đã nhận diện); USB/box gắn
// ngoài (whole_device) vẫn cho chọn GPT/MBR vì định dạng toàn đĩa.
function syncTableChoice() {
  const fs = $('tableFieldset');
  if (!fs) return;
  const det = $('tableDetected');
  const d = S.selected;
  if (d && d.system_disk) {
    const kind = d.table_kind === 'gpt' ? 'gpt' : 'mbr';
    S.table = kind;
    fs.querySelectorAll('input[name=table]').forEach(r => { r.checked = r.value === kind; r.disabled = true; });
    if (det) { det.hidden = false; det.textContent = kind.toUpperCase(); }
  } else {
    fs.querySelectorAll('input[name=table]').forEach(r => { r.disabled = false; });
    if (det) det.hidden = true;
  }
}
function renderSteps() {
  const items = [...document.querySelectorAll('.step')];
  items.forEach(li => {
    const n = Number(li.dataset.step);
    let st;
    if (stepDone(n)) st = 'done';
    else if (n === 4 && jobActive(lastJob)) st = 'active';
    else if (n === S.step && stepUnlocked(n)) st = 'active';
    else if (n === 4 && S.step === 4) st = 'active'; // khoi phuc job ket thuc (huy/loi)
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
  // Ghi chu buoc 1/3 KHONG dung `headline` (chuoi do la TIENG VIET tu assess):
  // o i18n chi nhan ten/so luong, khong lai ngon ngu (owner: "mac dinh tieng Anh
  // nhung lai hien tieng Viet lan lon").
  $('n1').textContent = S.selected ? (S.selected.name || S.selected.path || '') : '';
  $('n2').textContent = S.mediaOk ? S.arch + ' · ' + S.table.toUpperCase() + ' · ' + S.datafs : '';
  $('n3').textContent = S.confirmed ? t('done_ok') : '';
  $('n4').textContent = '';
  // footer
  const done = [1, 2, 3].filter(stepDone).length;
  $('pbar').value = Math.max(1, S.step);
  $('pnote').textContent = t('step_of').replace('{n}', S.step).replace('{total}', 4);
  // timeout menu boot chi ap cho O CUNG (boot entry firmware);
  // USB tu boot, khong co gi de cho ⇒ an ca truong lan chu thich.
  const tr = $('timeout-row');
  if (tr) tr.hidden = !!(S.selected && S.selected.removable);
  syncTableChoice();
  $('back').disabled = S.step <= 1;
  const nextBtn = $('next');
  const canNext = S.step < 4 && stepDone(S.step);
  nextBtn.disabled = !canNext;
  nextBtn.hidden = S.step >= 4;
  // tong hop xac nhan
  if (S.step === 3) renderSummary();
  // Dang chay job thi moi dieu khien (tru Stop + doi ngon ngu) phai bi khoa;
  // renderSteps co the chay lai luc doi ngon ngu nen phai ap lai khoa o day.
  setControlsLocked(jobActive(lastJob));
  void done;
}

function renderSummary() {
  const el = $('csum'); if (!el) return;
  const d = S.selected || {};
  // ten dia theo cung quy tac voi buoc 1 (hang + dung luong), KHONG
  // dung `headline` cua assess (chuoi tieng Viet) => giu giao dien mot ngon ngu.
  el.innerHTML =
    '<b>' + t('summary_drive') + ':</b> ' + esc(S.selected ? driveTitle(d) : '-') + '<br>' +
    '<b>' + t('summary_table') + ':</b> ' + S.table.toUpperCase() + ' · ' +
    '<b>' + t('summary_arch') + ':</b> ' + esc(S.arch) + ' · ' +
    '<b>' + t('summary_fs') + ':</b> ' + esc(S.datafs) + ' · ' +
    '<b>' + t('summary_label') + ':</b> ' + esc(S.label);
}

// Escape HTML: gia tri den tu API/may khac khong duoc chen thang vao innerHTML.
function esc(s) {
  return String(s == null ? '' : s).replace(/[&<>"']/g, c => (
    { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]
  ));
}

function goStep(n) {
  if (n < 1 || n > 4) return;
  if (n > S.step && !stepUnlocked(n)) return;
  S.step = n;
  // vao buoc 3, xac nhan cu chi con hieu luc neu dia + tuy chon
  // khong doi ke tu luc tick; doi roi thi bo tick, bat tick lai tu dau.
  if (n === 3) {
    if (confirmKey !== currentConfirmKey()) invalidateConfirm();
    else refreshConfirmed();
  }
  renderSteps();
  // vao buoc 2 thi tu kiem asset (ke ca tai asset ghim con thieu);
  // Next chi sang khi kiem xong va dat — khong con nut Check Asset rieng.
  if (n === 2) void checkAssets();
  // vao buoc 4 thi tai lai danh sach child token (token vua tao
  // o lan ghi truoc phai xuat hien de chon tiep).
  if (n === 4) void loadChildTokens();
}

/* ---------- buoc 1: dia ---------- */
// Nhan trang thai assess theo I18N (`verdict_*`), khong hien `headline` tieng
// Viet cua tang Rust tren giao dien tieng Anh.
// `selectable` (dung duoc) KHAC `formattable` (format duoc): dia he thong dung
// duoc o che do ghi ke (`Sidecar`) nhung van khong format duoc.
function verdictLabel(d) {
  // dia he thong co volume ghi ke thi chon duoc (sidecar); khong
  // co volume du cho thi assess la Impossible ⇒ `selectable=false` truoc.
  if (d.selectable === false) return t('verdict_impossible');
  if (d.system_disk) return t('verdict_system_disk');
  const v = d.verdict || '';
  if (v === 'impossible') return t('verdict_impossible');
  if (v === 'non_destructive') return t('verdict_safe');
  if (v === 'destructive') return t('verdict_destructive');
  return t('verdict_unknown');
}
// Dung luong dang chuoi — "32 GB" (khong hien ".0"); duoi 1 GB thi hien MB.
function sizeText(bytes) {
  const gb = Number(bytes || 0) / 1073741824;
  if (gb >= 1) {
    const r = Math.round(gb);
    return (Math.abs(gb - r) < 0.05 ? r : Number(gb.toFixed(1))) + ' GB';
  }
  return (gb * 1024).toFixed(0) + ' MB';
}
// TEN CHINH cua dia = hang san xuat + dung luong (vd "Kingston 32 GB").
// Uu tien `vendor`, roi `model`, roi `id` — serial KHONG bao gio lam ten chinh
// (serial la thong tin phu, xem `deviceMeta`). Truoc day ten chinh la `id`, ma
// `id` la GUID/serial nen nguoi dung chi thay so serial.
function driveTitle(d) {
  const brand = (d.vendor || d.model || '').replace(/\s+/g, ' ').trim();
  const size = sizeText(d.size);
  if (brand) return brand + ' ' + size;
  return (d.id || d.path || '-').replace(/\s+/g, ' ').trim() + ' · ' + size;
}
// Thong tin PHU cua mot dia: dinh danh + ket luan assess (nhan i18n).
// Nguoi dung nhan dien dia bang so trong `id` (GUID GPT / chu ky MBR / serial —
// chinh la so truoc day lam TEN CHINH), nen uu tien no; them serial PHAN CUNG khi
// khac. Bo tien to `DISK:`/`SN:`/`DEV:` de dong gon, tranh lap khi `id` da lay
// tu serial (`SN:`).
function deviceMeta(d) {
  const idNum = String(d.id || '').replace(/^(DISK|SN|DEV):/i, '').replace(/\s+/g, ' ').trim();
  const sn = (d.serial || '').replace(/\s+/g, ' ').trim();
  const parts = [];
  if (idNum) parts.push(idNum);
  if (sn && sn.toLowerCase() !== idNum.toLowerCase()) parts.push(sn);
  parts.push(verdictLabel(d));
  return parts.join(' · ');
}

// Poll /api/devices dinh ky de tu nhan USB cam moi (Windows + Linux: server
// enumerator lai thiet bi moi request /api/devices). Dung chung mot duong
// cho ca hai HDH, khong watcher chi-Windows.
const DEV_POLL_MS = 2500;
let devPollTimer = null;
let devReqSeq = 0;
let devSig = '';
function deviceSignature(devs) {
  return JSON.stringify((devs || []).map(d => [
    d.id, d.path, d.size, d.vendor, d.model, d.serial, d.removable,
    d.system_disk, d.verdict, d.selectable, d.table_kind, d.sidecar_mount, d.name
  ]));
}
// `opts.silent`: goi tu poll nen — loi mang tam thoi thi giu nguyen danh sach
// cu (khong nhay "No device detected"), danh sach khong doi thi khong ve lai
// DOM (khong mat focus/lua chon).
async function loadDevices(opts) {
  const silent = !!(opts && opts.silent);
  const seq = ++devReqSeq;
  const [s, v] = await j('GET', '/api/devices');
  if (seq !== devReqSeq) return;
  if (isFail(s)) {
    if (silent) return;
    const list = $('devlist'); if (!list) return;
    list.innerHTML = '';
    S.devices = [];
    $('devsum').textContent = t('devices_empty');
    return;
  }
  const list = $('devlist'); if (!list) return;
  const devs = v.devices || [];
  // Khoi phuc lua chon tu server (sau F5 / refresh trang).
  if (!S.selectedId && v.selected) {
    const cur = devs.find(x => x.id === v.selected);
    if (cur) { S.selectedId = cur.id; S.selected = cur; }
  }
  const sig = deviceSignature(devs);
  if (silent && sig === devSig) return;
  devSig = sig;
  list.innerHTML = '';
  S.devices = devs;
  if (S.devices.length === 0) {
    if (S.selectedId) { S.selectedId = null; S.selected = null; invalidateConfirm(); }
    $('devsum').textContent = t('devices_empty');
    $('devdetail').textContent = '';
    renderSteps();
    return;
  }
  $('devsum').textContent = t('devices_count').replace('{n}', S.devices.length);
  // Dia da chon bien mat (vd vua ghi lai bang phan vung => id doi) thi bo
  // chon va bo tick xac nhan; nguoi dung chon lai tu danh sach moi.
  if (S.selectedId && !S.devices.some(x => x.id === S.selectedId)) {
    S.selectedId = null;
    S.selected = null;
    invalidateConfirm();
  } else if (S.selectedId) {
    // Dia con do nhung thuoc tinh co the da doi (bang phan vung/size sau khi
    // ghi) => lay ban moi de buoc 2/3/3-summary khong dung snapshot cu.
    S.selected = S.devices.find(x => x.id === S.selectedId) || S.selected;
  }
  S.devices.forEach(d => {
    // chi chan khi assess ket luan Impossible. Dia he thong co
    // volume de ghi ke la HOP LE (che do `sidecar`).
    const blocked = d.selectable === false;
    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'dev' + (blocked ? ' is-blocked' : '') + (d.id === S.selectedId ? ' is-active' : '');
    btn.setAttribute('aria-pressed', String(d.id === S.selectedId));
    btn.innerHTML = '<span class="dev-dot" aria-hidden="true"></span><span class="dev-txt"><span class="dev-name"></span><span class="dev-meta"></span></span>';
    btn.querySelector('.dev-name').textContent = driveTitle(d);
    btn.querySelector('.dev-meta').textContent = deviceMeta(d);
    btn.addEventListener('click', async () => {
      if (blocked) { $('devdetail').textContent = t('verdict_impossible'); return; }
      const [st, sv] = await j('POST', '/api/device/select', { id: d.id });
      if (isFail(st)) { $('devdetail').textContent = errLine(st, sv); return; }
      S.selectedId = d.id;
      S.selected = sv.selected || d;
      invalidateConfirm();
      refreshConfirmLabels();
      $('devdetail').textContent = deviceMeta(d);
      loadDevices(); renderSteps();
    });
    const li = document.createElement('li'); li.appendChild(btn); list.appendChild(li);
  });
  if (S.selectedId) { const cur = S.devices.find(x => x.id === S.selectedId); $('devdetail').textContent = cur ? deviceMeta(cur) : ''; }
  renderSteps();
}
function stopDevPoll() { if (devPollTimer) { clearTimeout(devPollTimer); devPollTimer = null; } }
function startDevPoll() {
  stopDevPoll();
  if (!isSignedIn() || !$('devlist')) return;
  devPollTimer = setTimeout(async () => {
    devPollTimer = null;
    try {
      // Dang ghi dia hoac tab an: khong quet dia (tranh nhieu + khong lam mat
      // danh sach trong luc kernel dang lock volume).
      if (!document.hidden && isSignedIn() && !jobActive(lastJob)) {
        await loadDevices({ silent: true });
      }
    } finally {
      // Tab an giua luc dang quet: visibilitychange se khoi dong lai khi hien.
      if (!document.hidden) startDevPoll();
    }
  }, DEV_POLL_MS);
}

/* ---------- buoc 2: media ---------- */
// Media da arch: KHONG bat nguoi dung chon arch x firmware x SB. Chi hoi arch
// (x86_64 vs aarch64); target duoc suy ra la UEFI+SB (mot media chay ca Legacy
// lan UEFI, ca SB Bat lan Tat — grub.cfg re nhanh luc chay).
async function loadMediaTargets() {
  const [s, v] = await j('GET', '/api/media/targets');
  if (isFail(s)) { $('mmsg').textContent = errLine(s, v); return; }
  S.targets = v.targets || [];
  S.assetsDir = v.assets_dir || null;
  // Khong co assets-dir => bao DUNG mot dong (owner: thong bao ra roi "serve was
  // started without --assets-dir" nam lan giua cac cau khac).
  if (!S.assetsDir) { assetState = { kind: 'no_dir' }; paintAssetMsg(); }
  renderSteps();
}
// ket luan kiem asset la STATE de ve lai theo ngon ngu hien tai.
// Truoc day cau ket luan (media_ready...) bi ghi thang textContent mot lan
// luc kiem xong nen doi ngon ngu khong dich lai duoc — nhin nhu chuoi
// tieng Viet hardcode khi nguoi dung doi sang tieng Anh. Fallback cua
// t() luon la ban tieng Anh (I18N.en) nen ve lai luc nao cung dung.
let assetState = { kind: 'idle' };
let assetMissing = [];
function paintAssetMsg() {
  const el = $('mmsg'); if (!el) return;
  const st = assetState;
  if (st.kind === 'ready') el.textContent = t('media_ready');
  else if (st.kind === 'ready_unpinned') el.textContent = t('media_ready_unpinned').replace('{n}', st.n);
  else if (st.kind === 'not_ready') el.textContent = t('media_not_ready').replace('{n}', st.n);
  else if (st.kind === 'checking') el.textContent = t('media_checking');
  else if (st.kind === 'no_dir') el.textContent = t('media_no_dir');
  else if (st.kind === 'no_target') el.textContent = t('media_no_target');
  else if (st.kind === 'error') el.textContent = st.text || '';
  else el.textContent = '';
  const det = $('mdetail');
  if (det) {
    det.innerHTML = '';
    assetMissing.forEach(x => {
      const li = document.createElement('li');
      li.textContent = x.file + ': ' + t('asset_' + x.state, x.state);
      det.appendChild(li);
    });
  }
}
// kiem asset TU DONG moi khi vao buoc 2 / doi arch / doi bang phan
// vung — nut Next chi sang khi kiem xong va dat. Khong con nut Check Asset.
let assetsChecking = false;
async function checkAssets() {
  if (assetsChecking) return;
  const target = targetFor(S.arch);
  if (!target) { S.mediaOk = false; assetState = { kind: 'no_target' }; assetMissing = []; paintAssetMsg(); renderSteps(); return; }
  if (!$('mmsg')) return;
  assetsChecking = true;
  assetMissing = [];
  assetState = { kind: 'checking' };
  paintAssetMsg();
  try {
    // `allow_unpinned=1`: GRUB2 shim/core do distro ky chua co hash trong bang
    // ghim, nen neu khong co co nay buoc 2 KHONG BAO GIO ready.
    // Cung nghia voi `--allow-unpinned` cua CLI; ket qua LUON duoc bao ra duoi
    // dang `unpinned_used` de khong ai tuong file do da duoc kiem hash.
    const [s, v] = await j('GET', '/api/media/assets?target=' + encodeURIComponent(target) + '&allow_unpinned=1&fetch=1');
    if (isFail(s)) {
      S.mediaOk = false; renderSteps();
      assetState = (v.error === 'assets_dir_not_set') ? { kind: 'no_dir' } : { kind: 'error', text: errLine(s, v) };
      paintAssetMsg();
      return;
    }
    // MOT dong ket luan; danh sach asset chi hien khi THIEU (owner: "can gon gang").
    if (v.ready) {
      S.mediaOk = true;
      assetState = v.unpinned_used ? { kind: 'ready_unpinned', n: v.unpinned_used } : { kind: 'ready' };
    } else {
      S.mediaOk = false;
      assetState = { kind: 'not_ready', n: v.missing || 0 };
    }
    assetMissing = (v.assets || []).filter(x => x.state === 'missing' || x.state === 'corrupt').map(x => ({ file: x.file, state: x.state }));
    paintAssetMsg();
    renderSteps();
  } finally {
    assetsChecking = false;
  }
}
function wireStep2() {
  document.querySelectorAll('input[name=table]').forEach(r => r.addEventListener('change', () => {
    S.table = (document.querySelector('input[name=table]:checked') || {}).value || 'mbr';
    S.mediaOk = false; invalidateConfirm(); renderSteps(); void checkAssets();
  }));
  $('datafs').addEventListener('change', () => { S.datafs = $('datafs').value; invalidateConfirm(); });
  $('label').addEventListener('input', () => { S.label = $('label').value || 'SEZOY_DATA'; invalidateConfirm(); });
  const march = $('march');
  if (march) march.addEventListener('change', () => { S.arch = march.value; S.mediaOk = false; invalidateConfirm(); renderSteps(); void checkAssets(); });
}

/* ---------- buoc 3: xac nhan ---------- */
// Nhan thu 2 phu thuoc CHE DO GHI: format thi hoi "khong phai dia he thong",
// ghi ke thi cau do vo nghia (dich CHINH LA dia he thong) — doi sang hoi dung
// dieu quan trong: "toi chap nhan khong format, chi chep file".
function confirm1Label() {
  // nhan xac nhan phai dung ngu nghia theo loai thiet bi. USB bi
  // dinh dang lai TOAN BO nen cau "tao phan vung moi o vung trong" la sai
  // voi USB; dia he thong ghi ke thi dung cau sidecar; o dia noi bo con lai
  // dung theo verdict (xoa bang phan vung hay them phan vung).
  if (S.selected && S.selected.removable) return t('confirm1_usb');
  if (S.selected && S.selected.system_disk) return t('confirm1_sidecar');
  if (S.selected && S.selected.verdict === 'destructive') return t('confirm1');
  return t('confirm1_nondestructive');
}
function confirm2Label() {
  if (S.selected && S.selected.removable) return t('confirm2_usb');
  if (S.selected && S.selected.system_disk) return t('confirm2_sidecar');
  // O dia noi bo: xac nhan khong chua du lieu can giu. Khong con cau
  // "khong phai o he thong" — dia he thong da dung cap cau sidecar rieng,
  // con o dia destructive noi bo thi viec "khong phai dia he thong" do
  // tang device chan o writer, khong phai noi dung de ky thuat vien tick.
  return t('confirm2_hdd');
}
function refreshConfirmLabels() {
  const l1 = $('cf1-label'); if (l1) l1.textContent = confirm1Label();
  const l2 = $('cf2-label'); if (l2) l2.textContent = confirm2Label();
}
// xac nhan o buoc 3 chi dung cho dung dia + dung tuy chon luc
// tick. Doi dia (buoc 1) hay doi tuy chon (buoc 2/3) la bo tick ca hai o va
// xoa xac nhan — truoc day checkbox con tick cu nhung `S.confirmed` da bi
// xoa khi chon lai dia, nen Next khong bao gio sang du nhin thay da tick.
let confirmKey = null;
function currentConfirmKey() {
  const bt = $('btimeout');
  return [S.selectedId || '', S.arch, S.table, S.datafs, S.label, bt ? bt.value : ''].join('|');
}
function invalidateConfirm() {
  confirmKey = null;
  if ($('cf1')) $('cf1').checked = false;
  if ($('cf2')) $('cf2').checked = false;
  S.confirmed = false;
  renderSteps();
}
function refreshConfirmed() {
  const both = $('cf1') && $('cf1').checked && $('cf2') && $('cf2').checked;
  S.confirmed = !!both && confirmKey === currentConfirmKey();
}
function wireStep3() {
  const upd = () => {
    refreshConfirmLabels();
    // tick DU CA HAI o moi enable Next, va chi khi
    // khoa hien tai khop khoa da xac nhan (dia/tuy chon khong doi ke tu luc tick).
    if ($('cf1').checked && $('cf2').checked) {
      confirmKey = currentConfirmKey();
    } else {
      confirmKey = null;
    }
    refreshConfirmed();
    renderSteps();
  };
  refreshConfirmLabels();
  $('cf1').addEventListener('change', upd);
  $('cf2').addEventListener('change', upd);
  const bt = $('btimeout');
  if (bt) bt.addEventListener('input', invalidateConfirm);
}

/* ---------- buoc 4: tao ---------- */
const jbar = () => $('jbar'), jtext = () => $('jtext'), jlog = () => $('jlog');
let lastJob = null, lastLog = [], jTimer = null;
function jobPct(p) { p = Number(p); return isFinite(p) ? Math.max(0, Math.min(100, p)) : 0; }
// Job con hieu luc khi server chua ket thuc. `queued` PHAI duoc coi la dang
// chay: `start_write_job` khoa volume/mo handle truoc khi ghi tien do, va
// truoc day UI dung poll ngay o `queued` ⇒ man hinh dung "Queued 0.0%".
function jobActive(job) {
  return !!job && (job.state === 'queued' || job.state === 'running');
}
/* ---------- toast thong bao (goc phai duoi, tu an sau 5 giay) ---------- */
const TOAST_MS = 5000;
let toastSeq = 0;
function dismissToast(el) {
  if (!el) return;
  if (el._timer) { clearTimeout(el._timer); el._timer = null; }
  if (el.parentNode) el.parentNode.removeChild(el);
}
function showToast(kind, key) {
  const stack = $('toast-stack'); if (!stack) return null;
  // Mot toast moi thay toast cu de khong chong chat.
  while (stack.firstChild) dismissToast(stack.firstChild);
  const tone = kind === 'error' ? 'error' : (kind === 'warn' || kind === 'warning') ? 'warn' : 'success';
  const el = document.createElement('div');
  el.className = 'toast toast--' + tone;
  el.dataset.toast = tone;
  el.dataset.toastKey = key;
  el.id = 'toast-' + (++toastSeq);
  if (tone === 'error') {
    el.setAttribute('role', 'alert');
  } else {
    el.setAttribute('role', 'status');
    el.setAttribute('aria-live', 'polite');
  }
  el.setAttribute('aria-atomic', 'true');
  const msg = document.createElement('p');
  msg.className = 'toast-msg';
  msg.textContent = t(key);
  el.appendChild(msg);
  const close = document.createElement('button');
  close.type = 'button';
  close.className = 'toast-close';
  close.setAttribute('aria-label', t('toast_close'));
  close.textContent = '\u00d7';
  close.onclick = () => dismissToast(el);
  el.appendChild(close);
  stack.appendChild(el);
  el._timer = setTimeout(() => dismissToast(el), TOAST_MS);
  return el;
}
// Khoa moi input/button trong #main, tru nut Stop (#jcancel); #lang nam
// ngoai #main nen van doi ngon ngu duoc. Luu trang thai disabled cu de tra lai
// dung (Back bi disable o buoc 1, Next bi disable khi buoc chua xong...).
function setControlsLocked(lock) {
  const m = $('main');
  if (m) m.querySelectorAll('button, input, select, textarea').forEach(el => {
    if (el.id === 'jcancel') return;
    if (lock) {
      if (el.dataset.lockPrev === undefined) el.dataset.lockPrev = el.disabled ? '1' : '0';
      el.disabled = true;
    } else if (el.dataset.lockPrev !== undefined) {
      el.disabled = el.dataset.lockPrev === '1';
      delete el.dataset.lockPrev;
    }
  });
  // Menu Account cung la thao tac: dong va khoa khi dang ghi dia.
  const acct = $('acct-toggle');
  if (acct) {
    if (lock) {
      acct.disabled = true;
      if ($('acct-panel')) $('acct-panel').hidden = true;
      acct.setAttribute('aria-expanded', 'false');
    } else {
      acct.disabled = false;
    }
  }
}
// Dong trang thai ngan tren thanh tien trinh: KHONG lap stage/state/detail
// (truoc day done => "Done: Done 100.0%, done"); log chi nam trong khung log.
function jobStatusText(job) {
  const pct = jobPct(job.progress).toFixed(1) + '%';
  const st = t('job_stage_' + job.stage), rs = t('job_state_' + job.state);
  if (job.state === 'done') return t('job_state_done') + ' ' + pct;
  if (job.state === 'cancelled') return t('job_state_cancelled') + ' ' + pct;
  if (job.state === 'error') return t('job_state_error') + ' ' + pct + (job.error ? (': ' + job.error) : '');
  return (st && rs && st !== rs ? st + ': ' + rs : (st || rs)) + ' ' + pct;
}
function applyJobPayload(v) {
  if (!v || typeof v !== 'object') return;
  lastJob = v.job || null;
  if (Array.isArray(v.log)) lastLog = v.log;
  else if (v.job && Array.isArray(v.job.log)) lastLog = v.job.log;
}
function setLogLines(logEl, lines) {
  logEl.hidden = lines.length === 0;
  const pane = logEl.closest('.apppane');
  if (pane) pane.classList.toggle('has-log', lines.length > 0);
  logEl.textContent = lines.join('\n');
  logEl.scrollTop = logEl.scrollHeight;
}
function renderJob() {
  if (!jtext()) return;
  const job = lastJob;
  const active = jobActive(job);
  const jc = $('jcancel');
  if (jc) {
    jc.disabled = !active;
    // Khi da bam Create thi nut Cancel doi thanh Stop (yeu cau owner).
    jc.textContent = active ? t('btn_job_stop') : t('btn_job_cancel');
  }
  setControlsLocked(active);
  const logEl = jlog();
  if (!job) {
    jtext().textContent = t('job_no_job');
    jbar().value = 0;
    setLogLines(logEl, (lastLog || []).slice());
    return;
  }
  jtext().textContent = jobStatusText(job);
  jbar().value = jobPct(job.progress);
  const lines = (lastLog && lastLog.length ? lastLog : (job.log || [])).slice();
  if (job.error && !lines.some(l => l.indexOf(job.error) >= 0)) lines.push(t('err_prefix') + ': ' + job.error);
  setLogLines(logEl, lines);
  // buoc 4 "done" khi job xong => 4 xanh
  const st4 = document.querySelector('.step[data-step="4"]');
  if (st4) {
    if (job.state === 'done') {
      st4.dataset.state = 'done';
      st4.classList.remove('is-locked', 'is-active');
    } else if (active) {
      st4.dataset.state = 'active';
      st4.classList.remove('is-locked');
      st4.classList.add('is-active');
    }
  }
}
function stopJobPoll() { if (jTimer) { clearTimeout(jTimer); jTimer = null; } }
function startJobPoll() { stopJobPoll(); pollJob(); }
async function pollJob() {
  let s = 0, txt = '';
  try {
    const r = await fetch('/api/job/stream', { headers: H, cache: 'no-store' });
    s = r.status; txt = await r.text();
  } catch (e) {
    // Loi tam thoi: van con job => thu lai, va bao ro thay vi dung im lang.
    if (jtext()) jtext().textContent = errLine(0, { error: 'network', message: String((e && e.message) || e) });
    if (jobActive(lastJob)) jTimer = setTimeout(pollJob, 1000);
    return;
  }
  if (s >= 400) {
    if (jtext()) jtext().textContent = t('err_prefix') + ' ' + s;
    if (jobActive(lastJob)) jTimer = setTimeout(pollJob, 1000);
    return;
  }
  let v = null;
  txt.split('\n').forEach(l => { if (l.indexOf('data:') === 0) { try { v = JSON.parse(l.slice(5).trim()); } catch (e) { } } });
  if (!v) { if (jobActive(lastJob)) jTimer = setTimeout(pollJob, 1000); return; }
  const wasActive = jobActive(lastJob);
  applyJobPayload(v);
  renderJob();
  // `queued` cung phai poll tiep (xem jobActive).
  if (!jobActive(lastJob)) {
    stopJobPoll();
    if (wasActive) void onJobFinished();
    return;
  }
  jTimer = setTimeout(pollJob, 500);
}
// Xong job ghi dia: xoa trang thai server (dia da chon + snapshot job) va dua
// wizard ve buoc 1 voi danh sach thiet bi moi (bang phan vung moi => id moi).
async function resetWizardAfterDone() {
  stopJobPoll();
  const [rs, rv] = await j('POST', '/api/device/reset', {});
  if (!isFail(rs) && rv && Array.isArray(rv.log)) lastLog = rv.log;
  lastJob = null;
  S.selectedId = null;
  S.selected = null;
  S.confirmed = false;
  S.mediaOk = false;
  confirmKey = null;
  if ($('cf1')) $('cf1').checked = false;
  if ($('cf2')) $('cf2').checked = false;
  if ($('devdetail')) $('devdetail').textContent = '';
  S.step = 1;
  renderSteps();
  renderJob();
  void loadChildTokens({ silent: true });
  await loadDevices();
}
// Job vua ket thuc: xong ⇒ refresh va quay lai buoc 1; huy/loi ⇒ giu buoc 4
// (log loi) va lam moi danh sach dia.
async function onJobFinished() {
  if (!lastJob) return;
  const finished = lastJob;
  if (finished.state === 'done') {
    await resetWizardAfterDone();
    showToast('success', 'toast_media_done');
    return;
  }
  if (finished.state === 'error') showToast('error', 'toast_media_error');
  else if (finished.state === 'cancelled') showToast('warn', 'toast_media_warn');
  await loadDevices();
  if (lastJob) {
    renderSteps();
    renderJob();
  }
}
// Khoi phuc job gan nhat tu server khi tai lai trang (F5): job dang chay ⇒
// poll tiep o buoc 4; job da xong ⇒ don trang thai va ve buoc 1; huy/loi ⇒
// mo buoc 4 voi log loi.
async function restoreJobSnapshot() {
  const [s, v] = await j('GET', '/api/job');
  if (isFail(s) || !v || typeof v !== 'object') return;
  if (Array.isArray(v.log)) lastLog = v.log;
  if (jobActive(lastJob)) return;
  if (!v.job) {
    lastJob = null;
    renderJob();
    return;
  }
  lastJob = v.job;
  if (lastJob.state === 'done') {
    await resetWizardAfterDone();
    showToast('success', 'toast_media_done');
    return;
  }
  S.step = 4;
  renderSteps();
  renderJob();
  if (jobActive(lastJob)) startJobPoll();
}
// Tra nut ve trang thai "chua chay" sau khi job/start bi tu choi.
function restoreJobButtons() {
  const jc = $('jcancel');
  if (jc) { jc.disabled = true; jc.textContent = t('btn_job_cancel'); }
  setControlsLocked(false);
}
function wireStep4() {
  $('jstart') && ($('jstart').onclick = async () => {
    // Media da arch: target suy ra tu arch (UEFI+SB; grub.cfg re nhanh luc chay).
    const target = targetFor(S.arch) || '';
    const isSys = !!(S.selected && S.selected.system_disk);
    const writeDisk = !!(S.selected && (S.selected.removable || isSys));
    // Token dang chon ma server bao khong co secret ⇒ bao ngay, khong gui
    // job/start de roi hien loi sau khi da khoa UI.
    const sel = $('childsel');
    const chosen = sel && sel.selectedOptions && sel.selectedOptions[0];
    if (chosen && chosen.disabled) {
      jtext().textContent = t('err_child_token_unavailable');
      return;
    }
    // Khoa ngay khi bam: Create disable, Cancel -> Stop enable. Neu request
    // loi thi mo lai o nhanh >=400/catch.
    setControlsLocked(true);
    const jc = $('jcancel');
    if (jc) { jc.disabled = false; jc.textContent = t('btn_job_stop'); }
    if (jtext()) jtext().textContent = t('job_starting');
    try {
      const [s, v] = await j('POST', '/api/job/start', {
        // Dia he thong: `ghi-dia` che do Sidecar (ghi ke + boot entry); USB:
        // `ghi-dia` che do WholeDevice (tao bang phan vung + ESP + DATA).
        mode: writeDisk ? 'ghi-dia' : 'cay-file', target: target,
        confirmations: (($('cf1') && $('cf1').checked) ? 1 : 0) + (($('cf2') && $('cf2').checked) ? 1 : 0),
        allow_system_disk_sidecar: isSys,
        table: S.table, datafs: S.datafs, label: S.label,
        boot_timeout: Number(($('btimeout') || {}).value) || 3,
        // "new" (mac dinh) hoac id token cu do ky thuat vien chon.
        child_choice: (($('childsel') || {}).value) || 'new',
      });
      if (isFail(s)) {
        jtext().textContent = errLine(s, v);
        restoreJobButtons();
        return;
      }
      applyJobPayload(v); renderJob(); startJobPoll(); void loadChildTokens();
    } catch (e) {
      jtext().textContent = errLine(0, { error: 'network', message: String((e && e.message) || e) });
      restoreJobButtons();
    }
  });
  $('jcancel') && ($('jcancel').onclick = async () => {
    if (!jobActive(lastJob)) return;
    const jc = $('jcancel');
    if (jc) jc.disabled = true;
    if (jtext()) jtext().textContent = t('job_stopping');
    try {
      const [s, v] = await j('POST', '/api/job/cancel');
      if (isFail(s)) jtext().textContent = errLine(s, v);
      else { lastJob = v.job || lastJob; if (Array.isArray(v.log)) lastLog = v.log; }
    } catch (e) {
      jtext().textContent = errLine(0, { error: 'network', message: String((e && e.message) || e) });
    }
    renderJob();
    if (jobActive(lastJob)) startJobPoll();
  });
}

/* ---------- tai khoan (trong details) ---------- */
function wireAccount() {
  // Account la menu hamburger tren topbar (truoc day la khoi mo
  // rong nam trong buoc 4). Bam nut de mo/dong; bam ra ngoai hoac Escape dong.
  const tg = $('acct-toggle'), panel = $('acct-panel');
  if (tg && panel) {
    const close = () => { panel.hidden = true; tg.setAttribute('aria-expanded', 'false'); };
    tg.addEventListener('click', ev => {
      ev.stopPropagation();
      const open = panel.hidden;
      panel.hidden = !open;
      tg.setAttribute('aria-expanded', String(open));
    });
    panel.addEventListener('click', ev => ev.stopPropagation());
    document.addEventListener('click', close);
    document.addEventListener('keydown', ev => { if (ev.key === 'Escape') close(); });
  }
  const refresh = refreshStatus;
  S.refresh = refresh;
  // menu Account khong con nut "Dang nhap bang ma thiet
  // bi", "Ghi sezoy-client.json" hay "Doi child token". Dang nhap bang parent
  // token/mat khau; child token + file config tu tao kem khi bat dau ghi dia
  // (job/start), con token cu thi chon o dropdown buoc 4. Nut doi token tay
  // truoc day bam nhieu lan la tao lien tuc token moi vo ich.
  // Dang xuat THAT. Neu may dang luu phien 30 ngay con han thi
  // hoi ky thuat vien co xoa luon phien da luu khong; dong y ⇒ xoa file
  // phien (lan mo sau bat dang nhap lai), khong dong y ⇒ chi dang xuat khoi
  // phien hien tai, giu nguyen phien da luu. Khong co phien luu ⇒ dang
  // xuat thang, khong hoi, khong cham vao file phien.
  $('signout') && ($('signout').onclick = async () => {
    let forget = false;
    const [ss, sv] = await j('GET', '/api/session');
    if (sv && sv.saved && sv.con_han) {
      forget = window.confirm(t('signout_forget_confirm'));
    }
    const [s, v] = await j('POST', '/api/auth/signout', { forget_save: forget });
    if (isFail(s)) { show(s, v); return; }
    try { location.reload(); } catch (e) { }
  });
  refresh();
}

/* ---------- ngon ngu ---------- */
function fillLangs() {
  const sel = $('lang'); if (!sel) return;
  const codes = Object.keys(I18N);
  sel.innerHTML = '';
  codes.forEach(c => { const o = document.createElement('option'); o.value = c; o.textContent = (I18N[c].metadata && I18N[c].metadata.name) || c; sel.appendChild(o); });
  sel.value = codes.includes(lang()) ? lang() : 'en';
  sel.onchange = () => {
    try { localStorage.setItem('sezoy-lang', sel.value); } catch (e) { }
    applyI18n();
    // ve lai moi chuoi DONG theo ngon ngu moi (ket luan asset,
    // dong tien trinh buoc 4 — ke ca "Chua co tien trinh nao.", dropdown
    // child token, danh sach dia). Truoc day cac cau nay giu nguyen ngon
    // ngu luc render nen doi ngon ngu khong dich duoc.
    refreshConfirmLabels();
    paintAssetMsg();
    document.querySelectorAll('#toast-stack .toast').forEach(el => {
      const m = el.querySelector('.toast-msg');
      if (m) m.textContent = t(el.dataset.toastKey || '');
      const c = el.querySelector('.toast-close');
      if (c) c.setAttribute('aria-label', t('toast_close'));
    });
    renderJob();
    fillChildOptions(childTokensLoaded, ($('childsel') || {}).value || 'new');
    renderRemote();
    void loadDevices();
    renderSteps();
    if (S.refresh) S.refresh();
  };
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
wireAuth();
wireRemoteTabs();
loadDevices();
loadMediaTargets();
renderSteps();
renderJob();  // buoc 4 chua chay job
void restoreJobSnapshot();  // F5: khoi phuc job da xong/dang chay + mo buoc 4
refreshStatus();  // quyet dinh hien login hay wizard => hien trang thai job thay vi de trong
startDevPoll();  // tu nhan USB cam moi, khong can F5