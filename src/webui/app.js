/* SEZOY Bootstrap Creator — wizard logic.
   Ảnh hưởng: state 4 buoc, moi buoc "done" khi hop le, "active" moi khi buoc
   truoc done, "locked" khi chua toi. i18n bundle chen o placeholder. */
/*__I18N__*/

const H = { 'X-SEZOY-Request': '1' };
const $ = id => document.getElementById(id);

/* ---------- OD-190: man hinh dang nhap (chan dau) ---------- */
let authState = 'idle';

// Hien man hinh login khi CHUA dang nhap; chi khi da co parent token
// (have_parent_token tro di) moi hien wizard. Chua dang nhap thi khong lo
// buoc nao cua wizard (steps/dia/Back/Next deu nam trong #main da bi an).
// `CH-1256`: `signedIn` la HAM doc `authState` moi lan goi. Truoc day no chi la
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
  const submit = async (path, payload, clearId) => {
    $('auth-msg').textContent = '';
    const [s, v] = await j('POST', path, payload);
    if (clearId && $(clearId)) $(clearId).value = '';
    if (s >= 400) { $('auth-msg').textContent = errLine(s, v); return; }
    await refreshStatus();
  };
  $('facc') && ($('facc').onsubmit = ev => {
    ev.preventDefault();
    submit('/api/auth/login', { account: $('auth-acc').value, password: $('auth-pw').value, slug: $('auth-slug') ? $('auth-slug').value.trim() : '', save: $('auth-save').checked }, 'auth-pw');
  });
  // Tab parent token: doi truc tiep parent_token -> child -> (config o buoc sau).
  // Dung /api/auth/login voi token? Khong: token la parent san. Ta goi y qua
  // /api/session (khong co route rieng) — thay vao do dung /api/auth/child sau
  // khi dat parent: hien tai API chua nhan parent truc tiep tu HTTP, nen tab
  // token dung cung co che device/child o phan Account.
  $('ftok') && ($('ftok').onsubmit = ev => {
    ev.preventDefault();
    submit('/api/auth/parent', { token: $('auth-tok').value, save: $('auth-save').checked }, 'auth-tok');
  });
}

// Trang thai dung chung tu /api/status (khong lo token).
async function refreshStatus() {
  const [s, v] = await j('GET', '/api/status');
  if (s >= 400) return v;
  authState = v.state || 'idle';
  $('state').textContent = t('state_' + authState) || authState || '…';
  $('state').className = 'pill ' + (authState === 'configured' ? 'ok' : authState === 'awaiting_approval' ? 'busy' : '');
  if (v.quota) { $('qtext').textContent = t('quota') + ' ' + (v.quota.remaining ?? '?') + '/' + (v.quota.limit ?? '?'); $('qbar').max = v.quota.limit || 1; $('qbar').value = v.quota.used || 0; }
  if (v.verification_uri && $('link')) { $('link').textContent = v.verification_uri; }
  renderAuth();
  // `CH-1245`: ngay khi đã đăng nhập, tải MỘT lần danh sách child token
  // (kèm trạng thái bind + quota) để đổ dropdown bước 4 và hiện số thiết
  // bị còn tạo được trong menu Account — không chờ tới lúc ghi đĩa.
  if (isSignedIn()) void loadChildTokens();
  return v;
}

/* ---------- CH-1245: danh sach child token ---------- */
let childTokensLoaded = [];
function fillChildOptions(list, prev) {
  const sel = $('childsel'); if (!sel) return;
  sel.innerHTML = '';
  const mk = (val, text) => {
    const o = document.createElement('option');
    o.value = val; o.textContent = text;
    sel.appendChild(o);
  };
  // Mac dinh: tao child token MOI cho lan ghi nay.
  mk('new', t('child_token_new'));
  list.forEach(tok => {
    if (tok.status === 'revoked') return;
    // `CH-1248`: hien thi DAY DU moi child token cua parent token, khong
    // vo hieu hoa token nao. Token tao o may khac van chon duoc; neu secret
    // khong co o kho may nay thi job/start moi bao loi ro rang (SaaS chi
    // giu hash, khong khoi phuc duoc secret da cap) — quyet dinh chon van
    // thuoc ky thuat vien.
    mk(tok.id, tok.id + (tok.label ? ' · ' + tok.label : '') + (tok.bound ? ' (' + t('child_bound') + ')' : ''));
  });
  const keep = [...sel.options].some(o => o.value === prev);
  sel.value = keep ? prev : 'new';
}
async function loadChildTokens() {
  const sel = $('childsel'); if (!sel) return;
  const prev = sel.value || 'new';
  const [s, v] = await j('GET', '/api/auth/child-tokens');
  if (s >= 400) {
    // `CH-1256`: KHONG nuot loi. Truoc day cho nay `return` im lang nen dropdown
    // rong ma khong ai biet vi sao; nguoi dung chi thay nut Tao bao
    // "Unexpected state. Refresh and try again." (409 `wrong_state` khi engine
    // thieu parent token). Hien dung ma loi de biet can dang nhap lai.
    fillChildOptions(childTokensLoaded, prev);
    show(s, v);
    return;
  }
  childTokensLoaded = v.child_tokens || [];
  if (v.quota) {
    $('qtext').textContent = t('quota') + ' ' + (v.quota.remaining ?? '?') + '/' + (v.quota.limit ?? '?');
    $('qbar').max = v.quota.limit || 1; $('qbar').value = v.quota.used || 0;
  }
  fillChildOptions(childTokensLoaded, prev);
}

/* ---------- i18n ---------- */
function lang() { try { return localStorage.getItem('sezoy-lang') || 'en'; } catch (e) { return 'en'; } }
function t(k, fallback) {
  const f = (I18N[lang()] && I18N[lang()].translations) || {};
  const b = (I18N.en && I18N.en.translations) || {};
  return f[k] || b[k] || (fallback !== undefined ? fallback : k);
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
// Loi API hien thi theo MA on dinh (`error`), dich bang khoa `err_<code>`
// o tung LOCALES. Khong dich duoc thi dung `message` tieng Anh cua server.
function errText(v) {
  const code = v && v.error;
  if (code) {
    const k = 'err_' + code;
    const f = (I18N[lang()] && I18N[lang()].translations) || {};
    const b = (I18N.en && I18N.en.translations) || {};
    if (f[k] || b[k]) return t(k);
  }
  return (v && (v.message || v.error)) || '';
}
function errLine(s, v) {
  const m = errText(v);
  return t('err_prefix') + ' ' + s + (m ? ' ' + m : '');
}
function show(s, v) {
  // `CH-1248`: khong con khoi JSON tho (#out da bo khoi HTML cung nut doi
  // child token) — chi hien cau loi dich theo ma loi khi co loi.
  if ($('err')) $('err').textContent = s >= 400 ? errLine(s, v) : '';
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

// `CH-1241`: khong con tu nhay buoc — nut Next (chi sang khi buoc hien tai
// done) la duong tien duy nhat; renderSteps chi ve lai trang thai.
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
  // `CH-1245`: timeout menu boot chi ap cho O CUNG (boot entry firmware);
  // USB tu boot, khong co gi de cho ⇒ an ca truong lan chu thich.
  const tr = $('timeout-row');
  if (tr) tr.hidden = !!(S.selected && S.selected.removable);
  $('back').disabled = S.step <= 1;
  const nextBtn = $('next');
  const canNext = S.step < 4 && stepDone(S.step);
  nextBtn.disabled = !canNext;
  nextBtn.hidden = S.step >= 4;
  // tong hop xac nhan
  if (S.step === 3) renderSummary();
  void done;
}

function renderSummary() {
  const el = $('csum'); if (!el) return;
  const d = S.selected || {};
  // `CH-1255`: ten dia theo cung quy tac voi buoc 1 (hang + dung luong), KHONG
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
  // `CH-1244`: vao buoc 3, xac nhan cu chi con hieu luc neu dia + tuy chon
  // khong doi ke tu luc tick; doi roi thi bo tick, bat tick lai tu dau.
  if (n === 3) {
    if (confirmKey !== currentConfirmKey()) invalidateConfirm();
    else refreshConfirmed();
  }
  renderSteps();
  // `CH-1241`: vao buoc 2 thi tu kiem asset (ke ca tai asset ghim con thieu);
  // Next chi sang khi kiem xong va dat — khong con nut Check Asset rieng.
  if (n === 2) void checkAssets();
  // `CH-1245`: vao buoc 4 thi tai lai danh sach child token (token vua tao
  // o lan ghi truoc phai xuat hien de chon tiep).
  if (n === 4) void loadChildTokens();
}

/* ---------- buoc 1: dia ---------- */
// Nhan trang thai assess theo I18N (`verdict_*`), khong hien `headline` tieng
// Viet cua tang Rust tren giao dien tieng Anh.
// `selectable` (dung duoc) KHAC `formattable` (format duoc): dia he thong dung
// duoc o che do ghi ke (`Sidecar`, OD-171) nhung van khong format duoc.
function verdictLabel(d) {
  // `CH-1239`: dia he thong co volume ghi ke thi chon duoc (sidecar); khong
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
// `CH-1255`: TEN CHINH cua dia = hang san xuat + dung luong (vd "Kingston 32 GB").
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

async function loadDevices() {
  const [s, v] = await j('GET', '/api/devices');
  const list = $('devlist'); if (!list) return;
  list.innerHTML = '';
  S.devices = v.devices || [];
  if (s >= 400 || S.devices.length === 0) { $('devsum').textContent = t('devices_empty'); return; }
  $('devsum').textContent = t('devices_count').replace('{n}', S.devices.length);
  S.devices.forEach(d => {
    // `OD-171`: chi chan khi assess ket luan Impossible. Dia he thong co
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
      if (st >= 400) { $('devdetail').textContent = errLine(st, sv); return; }
      S.selectedId = d.id;
      S.selected = sv.selected || d;
      invalidateConfirm();
      refreshConfirmLabels();
      $('devdetail').textContent = deviceMeta(d);
      loadDevices(); renderSteps();
    });
    const li = document.createElement('li'); li.appendChild(btn); list.appendChild(li);
  });
  if (S.selectedId) { const cur = S.devices.find(x => x.id === S.selectedId); if (cur) $('devdetail').textContent = deviceMeta(cur); }
  renderSteps();
}

/* ---------- buoc 2: media ---------- */
// Media da arch: KHONG bat nguoi dung chon arch x firmware x SB. Chi hoi arch
// (x86_64 vs aarch64); target duoc suy ra la UEFI+SB (mot media chay ca Legacy
// lan UEFI, ca SB Bat lan Tat — grub.cfg re nhanh luc chay).
async function loadMediaTargets() {
  const [s, v] = await j('GET', '/api/media/targets');
  if (s >= 400) { $('mmsg').textContent = t('err_prefix') + ' ' + s; return; }
  S.targets = v.targets || [];
  S.assetsDir = v.assets_dir || null;
  // Khong co assets-dir => bao DUNG mot dong (owner: thong bao ra roi "serve was
  // started without --assets-dir" nam lan giua cac cau khac).
  if (!S.assetsDir) { assetState = { kind: 'no_dir' }; paintAssetMsg(); }
  renderSteps();
}
// `CH-1248`: ket luan kiem asset la STATE de ve lai theo ngon ngu hien tai.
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
// `CH-1241`: kiem asset TU DONG moi khi vao buoc 2 / doi arch / doi bang phan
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
    // ghim (`assets.rs`), nen neu khong co co nay buoc 2 KHONG BAO GIO ready.
    // Cung nghia voi `--allow-unpinned` cua CLI; ket qua LUON duoc bao ra duoi
    // dang `unpinned_used` de khong ai tuong file do da duoc kiem hash.
    const [s, v] = await j('GET', '/api/media/assets?target=' + encodeURIComponent(target) + '&allow_unpinned=1&fetch=1');
    if (s >= 400) {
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
  // `CH-1248`: nhan xac nhan phai dung ngu nghia theo loai thiet bi. USB bi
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
// `CH-1244`: xac nhan o buoc 3 chi dung cho dung dia + dung tuy chon luc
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
    // `CH-1241` + `CH-1244`: tick DU CA HAI o moi enable Next, va chi khi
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
let lastJob = null, jTimer = null;
function jobPct(p) { p = Number(p); return isFinite(p) ? Math.max(0, Math.min(100, p)) : 0; }
function renderJob() {
  if (!jtext()) return;
  const job = lastJob;
  // `CH-1244`: chua chay job (hoac da xong/loi) thi khong co gi de huy.
  const jc = $('jcancel');
  if (jc) jc.disabled = !(job && job.state === 'running');
  if (!job) { jtext().textContent = t('job_no_job'); jbar().value = 0; jlog().textContent = ''; return; }
  const st = t('job_stage_' + job.stage), rs = t('job_state_' + job.state);
  jtext().textContent = st + ': ' + rs + ' ' + jobPct(job.progress).toFixed(1) + '%' + (job.detail ? (', ' + job.detail) : '');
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
    // Media da arch: target suy ra tu arch (UEFI+SB; grub.cfg re nhanh luc chay).
    const target = targetFor(S.arch) || '';
    const isSys = !!(S.selected && S.selected.system_disk);
    // `CH-1251`: USB (removable) LA dich GHI THAT. Truoc day chi dia he thong
    // moi di `ghi-dia`; moi dia khac (ke ca USB) roi vao `cay-file` nen nut
    // "Create boot media" chi dung cay thu muc trong out-dir (`.run-out`) va
    // KHONG cham vao USB — dung loi owner bao. Tu day: da chon dia ghi duoc
    // (`removable` hoac dia he thong) ⇒ `ghi-dia`; `cay-file` chi con la duong
    // an toan khi khong co dia nao (khong the tới buoc 4).
    const writeDisk = !!(S.selected && (S.selected.removable || isSys));
    const [s, v] = await j('POST', '/api/job/start', {
    // Dia he thong: `ghi-dia` che do Sidecar (ghi ke + boot entry); USB:
    // `ghi-dia` che do WholeDevice (tao bang phan vung + ESP + DATA).
    mode: writeDisk ? 'ghi-dia' : 'cay-file', target: target,
    confirmations: (($('cf1') && $('cf1').checked) ? 1 : 0) + (($('cf2') && $('cf2').checked) ? 1 : 0),
    allow_system_disk_sidecar: isSys,
    table: S.table, datafs: S.datafs, label: S.label,
    boot_timeout: Number(($('btimeout') || {}).value) || 3,
    // `CH-1245`: "new" (mac dinh) hoac id token cu do ky thuat vien chon.
    child_choice: (($('childsel') || {}).value) || 'new',
  });
    if (s >= 400) { jtext().textContent = errLine(s, v); return; }
    lastJob = v.job || null; renderJob(); startJobPoll(); void loadChildTokens();
  });
  $('jcancel') && ($('jcancel').onclick = async () => { const [s, v] = await j('POST', '/api/job/cancel'); if (s < 400) { lastJob = v.job || null; renderJob(); } });
}

/* ---------- tai khoan (trong details) ---------- */
function wireAccount() {
  // `CH-1241`: Account la menu hamburger tren topbar (truoc day la khoi mo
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
  // `CH-1245`+`CH-1248`: menu Account khong con nut "Dang nhap bang ma thiet
  // bi", "Ghi sezoy-client.json" hay "Doi child token". Dang nhap bang parent
  // token/mat khau; child token + file config tu tao kem khi bat dau ghi dia
  // (job/start), con token cu thi chon o dropdown buoc 4. Nut doi token tay
  // truoc day bam nhieu lan la tao lien tuc token moi vo ich.
  // `CH-1245`: Dang xuat THAT. Neu may dang luu phien 30 ngay con han thi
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
    if (s >= 400) { show(s, v); return; }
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
    // `CH-1248`: ve lai moi chuoi DONG theo ngon ngu moi (ket luan asset,
    // dong tien trinh buoc 4 — ke ca "Chua co tien trinh nao.", dropdown
    // child token, danh sach dia). Truoc day cac cau nay giu nguyen ngon
    // ngu luc render nen doi ngon ngu khong dich duoc.
    refreshConfirmLabels();
    paintAssetMsg();
    renderJob();
    fillChildOptions(childTokensLoaded, ($('childsel') || {}).value || 'new');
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
loadDevices();
loadMediaTargets();
renderSteps();
renderJob();  // buoc 4 chua chay job
refreshStatus();  // OD-190: quyet dinh hien login hay wizard => hien trang thai job thay vi de trong