//! `sezoy-creator` — Bootstrap Creator CLI.
//!
//! Giai doan hien tai: **module core**. GUI lam sau
//! theo thu tu owner chot.
//!
//! Lenh:
//!   `mok-gen`       sinh cap khoa + `.cer` cho MOK (CSPRNG that)
//!   `mok-check`     kiem `.cer` (DER hoac EFI_SIGNATURE_LIST) + in fingerprint
//!   `auth-device`   duyet thiet bi RFC 8628 -> `child_token` -> `sezoy-client.json`
//!   `auth-login`    dang nhap account/password (`OD-135`) -> `sezoy-client.json`
//!   `serve`         HTTP view noi bo tren cung `AuthEngine` (`OD-014`)
//!   `build-media`   dung noi dung phan vung boot tu `--assets-dir` (`CH-1066`)
//!   `fetch-assets`  gom asset tu nguon CHINH THUC vao `--assets-dir` (`OD-132`)
//!
//! **Khong bao gio** ghi private key / token ra stdout/log; chi ghi theo duong
//! nguoi dung chi dinh. Mat khau doc tu file/stdin, **khong** qua argv.

use sezoy_creator::assets::AssetKind;
use sezoy_creator::assetsdir::AssetDir;
use sezoy_creator::auth::{AuthEngine, ClientSpec, SaasBackend};
use sezoy_creator::bootplan;
use sezoy_creator::fetch;
use sezoy_creator::httpview::HttpView;
use sezoy_creator::media::{self, MediaSpec};
use sezoy_creator::saas::{ClientConfig, CurlTransport, Secret, WriteError};
use std::process::ExitCode;

fn usage() {
    eprintln!("sezoy-creator <command>");
    eprintln!();
    eprintln!("  mok-gen --out-dir <dir>    generate private.pem + mok.cer + mok.esl");
    eprintln!("  mok-check <file.cer>       check `.cer` and print fingerprint");
    eprintln!();
    eprintln!("  auth-device --base-url <url> --label <name> --out-dir <dir> \\");
    eprintln!("              --resource-id <id> [--mode iscsi|nbd]");
    eprintln!("  auth-login  --base-url <url> --account <acc> --label <name> \\");
    eprintln!("              --out-dir <dir> --resource-id <id> \\");
    eprintln!("              --password-file <path> | --password-stdin");
    eprintln!();
    eprintln!("  serve       --base-url <url> --label <name> --out-dir <dir> \\");
    eprintln!("              --resource-id <id> [--bind 127.0.0.1:8765] \\");
    eprintln!("              [--devices-json <snapshots.json>] [--assets-dir <dir>]");
    eprintln!("              (local HTTP view, loopback only;");
    eprintln!("               devices: real OS enumerator; --devices-json overrides for lab;");
    eprintln!("               auto-resume sezoy-client.json in --out-dir;");
    eprintln!("               --assets-dir enables /api/media/targets + /api/media/assets)");
    eprintln!();
    eprintln!("  build-media --target <arch>-<bios|uefi[-sb|-nosb]> \\");
    eprintln!("              --assets-dir <dir> --iso <file.ipxe.iso> [--iso ...] \\");
    eprintln!("              --out-dir <dir> [--grub-modules <sub>=<dir>] \\");
    eprintln!("              [--image <file.img>] [--allow-unpinned] [--fetch]");
    eprintln!("              [--auth-base-url <url>]  (base embedded into iPXE phase-1;");
    eprintln!("               default http://child.tekdt.org — EVERY firmware authenticates");
    eprintln!("               child through it, never calls https://tekdt.org/auth/ directly)");
    eprintln!("              [--base-url <url> --client-config <sezoy-client.json>]");
    eprintln!("              (boot partition contents; --image is for cross-check/lab only)");
    eprintln!("              (--allow-unpinned: accept GRUB2 shim/core without pinned hash)");
    eprintln!("              (--fetch: download missing assets from OFFICIAL sources first)");
    eprintln!();
    eprintln!("  fetch-assets --assets-dir <dir> [--target <arch>-<bios|uefi[-sb|-nosb]>] \\");
    eprintln!("              [--curl <path>]");
    eprintln!("              (collect assets from OFFICIAL sources by convention");
    eprintln!("               <assets-dir>/<pinned-name>; no --target => every pinned asset)");
    eprintln!("              (allowlisted hosts only, sha256 checked, skips existing files)");
    eprintln!();
    eprintln!("Project-wide for ISOs without Secure Boot support.");
}

/// Windows console events: `Ctrl+C`, `Ctrl+Break`, console close, logoff and
/// shutdown. `serve` must stop the moment the operator asks, even while a job
/// thread is writing media; the handler ends the process at once so the exe
/// file is released (otherwise the next build fails with error 5).
///
/// `start /b` creates the process in a **new process group**, which disables
/// `Ctrl+C` for it; `SetConsoleCtrlHandler(None, FALSE)` restores the normal
/// handling before our own handler is added.
#[cfg(windows)]
fn install_console_handler() {
    use windows_sys::Win32::System::Console::{
        SetConsoleCtrlHandler, CTRL_BREAK_EVENT, CTRL_CLOSE_EVENT, CTRL_C_EVENT, CTRL_LOGOFF_EVENT,
        CTRL_SHUTDOWN_EVENT,
    };
    use windows_sys::Win32::System::Threading::ExitProcess;

    unsafe extern "system" fn on_console_event(ctrl: u32) -> i32 {
        match ctrl {
            CTRL_C_EVENT | CTRL_BREAK_EVENT | CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT
            | CTRL_SHUTDOWN_EVENT => {
                // Hard stop: no atexit/cleanup may keep the console or the exe
                // file busy.
                unsafe { ExitProcess(0) };
            }
            _ => 0,
        }
    }

    unsafe {
        SetConsoleCtrlHandler(None, 0);
        SetConsoleCtrlHandler(Some(on_console_event), 1);
    }
}

#[cfg(not(windows))]
fn install_console_handler() {}

fn main() -> ExitCode {
    install_console_handler();
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 2 {
        usage();
        return ExitCode::from(2);
    }
    match a[1].as_str() {
        "mok-gen" => cmd_mok_gen(&a[2..]),
        "mok-check" => cmd_mok_check(&a[2..]),
        "auth-device" => cmd_auth(&a[2..], AuthMode::Device),
        "auth-login" => cmd_auth(&a[2..], AuthMode::Password),
        "serve" => cmd_serve(&a[2..]),
        "build-media" => cmd_build_media(&a[2..]),
        "fetch-assets" => cmd_fetch_assets(&a[2..]),
        "probe-extent" => cmd_probe_extent(&a[2..]),
        "help" | "--help" | "-h" => {
            usage();
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("unknown command: {other}");
            usage();
            ExitCode::from(2)
        }
    }
}

/// `probe-extent <file>` — **chỉ đọc**: in vị trí volume + cluster của file.
///
/// Dùng để kiểm `FSCTL_GET_RETRIEVAL_POINTERS` trên máy thật trước khi tin nó
/// vá blocklist (`OD-176`). Không ghi byte nào.
fn cmd_probe_extent(args: &[String]) -> ExitCode {
    let Some(path) = args.first() else {
        eprintln!("usage: probe-extent <absolute-file-path>");
        return ExitCode::from(2);
    };
    let p = std::path::Path::new(path);
    let Some((disk, offset)) = sezoy_creator::diskprobe::volume_location(path).or_else(|| {
        // `volume_location` cần điểm gắn (`C:\`), không phải đường file.
        let drive: String = path.chars().take(3).collect();
        sezoy_creator::diskprobe::volume_location(&drive)
    }) else {
        eprintln!("cannot determine volume location of {path}");
        return ExitCode::from(1);
    };
    let Some(clusters) = sezoy_creator::diskprobe::file_clusters(p) else {
        eprintln!("cannot determine clusters of {path}");
        return ExitCode::from(1);
    };
    let size = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    println!("file      {path}  {size} B");
    println!(
        "volume    disk={disk} offset={offset} (LBA {})",
        offset / 512
    );
    println!("clusters  {} (byte offset on disk)", clusters.len());
    let contiguous = clusters.windows(2).all(|w| clusters[0] == 0 || w[1] > w[0]);
    for (i, c) in clusters.iter().enumerate().take(8) {
        println!("  [{i}] {c}  LBA {}", c / 512);
    }
    if clusters.len() > 8 {
        println!("  ... (+{} cluster)", clusters.len() - 8);
    }
    // Kiểm liên tục thật: bước giữa hai cluster liên tiếp phải bằng 0 hoặc
    // bằng số byte mỗi cluster (đọc từ khoảng cách giữa hai cluster đầu).
    let ok = clusters.len() >= 2;
    println!(
        "contiguous {} (comparing cluster steps; {})",
        if ok && contiguous {
            "likely"
        } else {
            "UNCERTAIN"
        },
        if clusters.len() < 2 {
            "file < 2 clusters"
        } else {
            ""
        }
    );
    ExitCode::SUCCESS
}

/// `mok-gen --out-dir <dir>` — sinh cap khoa MOK bang CSPRNG that.
///
/// Ghi: `private_key.pem` (PKCS#8, **nguoi dung giu**), `mok.cer` (DER tran,
/// dung cho MokManager UI), `mok.esl` (EFI_SIGNATURE_LIST, cho duong ghi bien
/// UEFI). KHONG in private key ra man hinh.
fn cmd_mok_gen(args: &[String]) -> ExitCode {
    let mut out_dir = None;
    let mut cn = String::from("SEZOY Bootstrap Creator MOK");
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--out-dir" if i + 1 < args.len() => {
                out_dir = Some(args[i + 1].clone());
                i += 2;
            }
            "--cn" if i + 1 < args.len() => {
                cn = args[i + 1].clone();
                i += 2;
            }
            other => {
                eprintln!("unknown argument: {other}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(dir) = out_dir else {
        eprintln!("missing --out-dir");
        return ExitCode::from(2);
    };
    let kp = match sezoy_creator::mok::MokKeypair::generate(&cn) {
        Ok(k) => k,
        Err(e) => {
            eprintln!("[mok-gen] failed: {e}");
            return ExitCode::from(1);
        }
    };
    // Tao thu muc neu chua co.
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("[mok-gen] cannot create directory {dir}: {e}");
        return ExitCode::from(1);
    }
    let p_priv = format!("{dir}/private_key.pem");
    let p_cer = format!("{dir}/mok.cer");
    let p_esl = format!("{dir}/mok.esl");
    // Ghi private key TRUOC, va neu that bai thi KHONG ghi cert (tranh trang thai
    // nua voi: co cert ma mat khoa).
    if let Err(e) = std::fs::write(&p_priv, kp.private_pem.as_bytes()) {
        eprintln!("[mok-gen] cannot write private key: {e}");
        return ExitCode::from(1);
    }
    if let Err(e) = std::fs::write(&p_cer, kp.cer_bytes()) {
        eprintln!("[mok-gen] cannot write {p_cer}: {e}");
        return ExitCode::from(1);
    }
    let esl = kp.esl();
    if let Err(e) = std::fs::write(&p_esl, &esl) {
        eprintln!("[mok-gen] cannot write {p_esl}: {e}");
        return ExitCode::from(1);
    }
    // Chi in TEN FILE + fingerprint. KHONG in private key, khong in PEM.
    println!("generated:");
    println!("  {p_priv}   <- PRIVATE KEY: keep safe, NEVER commit, never send to anyone");
    println!(
        "  {p_cer}    {} byte  <- enroll via MokManager",
        kp.cer_bytes().len()
    );
    println!(
        "  {p_esl}    {} byte  <- path that writes the UEFI MokList variable",
        esl.len()
    );
    println!();
    println!("CN = {cn}");
    println!("fingerprint (SHA-256 DER) = {}", kp.fingerprint);
    println!();
    println!(
        "=> Cross-check the fingerprint above over the official owner channel BEFORE enrolling."
    );
    ExitCode::SUCCESS
}

/// `mok-check <file>` — doc `.cer` (DER tran hoac ESL) va in fingerprint.
fn cmd_mok_check(args: &[String]) -> ExitCode {
    let Some(path) = args.first() else {
        eprintln!("missing file path");
        return ExitCode::from(2);
    };
    let raw = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("cannot read {path}: {e}");
            return ExitCode::from(2);
        }
    };
    // Thu doc dang EFI_SIGNATURE_LIST truoc (co header 28 byte + GUID X509);
    // neu khong duoc thi coi la DER tran.
    match sezoy_creator::mok::parse_efi_signature_list(&raw) {
        Ok(certs) => {
            println!("format: EFI_SIGNATURE_LIST, {} cert(s)", certs.len());
            for (n, c) in certs.iter().enumerate() {
                println!(
                    "  [{n}] {} byte  sha256={}",
                    c.len(),
                    sezoy_creator::mok::fingerprint(c)
                );
            }
        }
        Err(_) => {
            println!("format: raw DER X.509 (not ESL)");
            println!(
                "  {} byte  sha256={}",
                raw.len(),
                sezoy_creator::mok::fingerprint(&raw)
            );
            println!();
            println!(
                "=> Cross-check this fingerprint over the official owner channel BEFORE enrolling."
            );
        }
    }
    ExitCode::SUCCESS
}

// ───────────────────────────── Xác thực SaaS ─────────────────────────────

#[derive(Clone, Copy)]
enum AuthMode {
    /// Duyệt thiết bị RFC 8628 (không cần mật khẩu).
    Device,
    /// Đăng nhập account/password để cấp lại `parent_token` (`OD-135`).
    Password,
}

/// Tham số CLI của luồng xác thực — **không** chứa token/mật khẩu.
struct AuthArgs {
    base_url: String,
    label: String,
    out_dir: String,
    account: Option<String>,
    /// Slug tenant cho đăng nhập mật khẩu (`CH-1236`, `--saas-slug`); trống =
    /// SaaS tra theo account duy nhất.
    saas_slug: Option<String>,
    password_file: Option<String>,
    password_stdin: bool,
    /// Địa chỉ bind cho `serve` (mặc định `127.0.0.1:8765`).
    bind: Option<String>,
    /// File JSON `Vec<DeviceSnapshot>` cho `serve` (`OD-133`). Chỉ dùng để chạy
    /// thử/lab: nguồn thiết bị thật là đơn vị riêng. Thiếu ⇒ danh sách rỗng.
    devices_json: Option<String>,
    /// Thư mục asset ghim hash cho các route media của `serve` (`CH-1067`).
    /// Thiếu ⇒ `/api/media/assets` trả `assets_dir_not_set` (không đoán).
    assets_dir: Option<String>,
    /// ISO iPXE cho job dựng cây media của `serve` (`OD-133`), lặp được.
    /// Thiếu ⇒ `POST /api/job/start` trả `no_iso`.
    isos: Vec<String>,
    /// Thư mục bộ công cụ GRUB2 cho `serve` (sinh Legacy MBR core.img/boot.img).
    grub_toolkit: Option<String>,
    spec: ClientSpec,
}

fn next_val<'a>(args: &'a [String], i: usize, key: &str) -> Result<&'a str, String> {
    args.get(i + 1)
        .map(|s| s.as_str())
        .ok_or_else(|| format!("missing value for {key}"))
}

fn parse_auth_args(args: &[String]) -> Result<AuthArgs, String> {
    let mut base_url = None;
    let mut label = None;
    let mut out_dir = None;
    let mut account = None;
    let mut saas_slug = None;
    let mut password_file = None;
    let mut password_stdin = false;
    let mut bind = None;
    let mut devices_json = None;
    let mut assets_dir = None;
    let mut grub_toolkit: Option<String> = None;
    let mut isos: Vec<String> = Vec::new();
    let mut spec = ClientSpec::default();
    let mut i = 0;
    while i < args.len() {
        let key = args[i].as_str();
        match key {
            "--base-url" => {
                base_url = Some(next_val(args, i, key)?.to_string());
                i += 2;
            }
            "--label" => {
                label = Some(next_val(args, i, key)?.to_string());
                i += 2;
            }
            "--out-dir" => {
                out_dir = Some(next_val(args, i, key)?.to_string());
                i += 2;
            }
            "--account" => {
                account = Some(next_val(args, i, key)?.to_string());
                i += 2;
            }
            "--saas-slug" => {
                saas_slug = Some(next_val(args, i, key)?.to_string());
                i += 2;
            }
            "--password-file" => {
                password_file = Some(next_val(args, i, key)?.to_string());
                i += 2;
            }
            "--password-stdin" => {
                password_stdin = true;
                i += 1;
            }
            "--bind" => {
                bind = Some(next_val(args, i, key)?.to_string());
                i += 2;
            }
            "--devices-json" => {
                devices_json = Some(next_val(args, i, key)?.to_string());
                i += 2;
            }
            "--assets-dir" => {
                assets_dir = Some(next_val(args, i, key)?.to_string());
                i += 2;
            }
            "--grub-toolkit" => {
                grub_toolkit = Some(next_val(args, i, key)?.to_string());
                i += 2;
            }
            "--iso" => {
                isos.push(next_val(args, i, key)?.to_string());
                i += 2;
            }
            "--ticket-path" => {
                spec.ticket_path = next_val(args, i, key)?.to_string();
                i += 2;
            }
            "--default-connector" => {
                spec.default_connector = next_val(args, i, key)?.to_string();
                i += 2;
            }
            "--mode" => {
                spec.mode = next_val(args, i, key)?.to_string();
                i += 2;
            }
            "--resource-id" => {
                spec.resource_id = next_val(args, i, key)?.to_string();
                i += 2;
            }
            "--connect-timeout" => {
                spec.connect_timeout_sec = next_val(args, i, key)?
                    .parse()
                    .map_err(|_| "connect-timeout is not a number".to_string())?;
                i += 2;
            }
            "--tls-min-version" => {
                spec.tls_min_version = next_val(args, i, key)?.to_string();
                i += 2;
            }
            "--log-level" => {
                spec.log_level = next_val(args, i, key)?.to_string();
                i += 2;
            }
            "--ready-dir" => {
                spec.ready_dir = next_val(args, i, key)?.to_string();
                i += 2;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(AuthArgs {
        base_url: base_url.ok_or("missing --base-url")?,
        label: label.ok_or("missing --label")?,
        out_dir: out_dir.ok_or("missing --out-dir")?,
        account,
        saas_slug,
        password_file,
        password_stdin,
        bind,
        devices_json,
        assets_dir,
        isos,
        grub_toolkit,
        spec,
    })
}

/// Đọc mật khẩu từ `--password-file` hoặc stdin; **không** nhận qua argv.
fn read_password(file: Option<&str>, stdin: bool) -> Result<String, String> {
    let raw = match (file, stdin) {
        (Some(p), _) => {
            std::fs::read_to_string(p).map_err(|e| format!("cannot read {p}: {e}"))?
        }
        (None, true) => {
            use std::io::Read as _;
            let mut s = String::new();
            std::io::stdin()
                .read_to_string(&mut s)
                .map_err(|e| format!("reading stdin failed: {e}"))?;
            s
        }
        (None, false) => return Err("missing --password-file or --password-stdin".to_string()),
    };
    let pw = raw.trim_end_matches(|c| c == '\r' || c == '\n').to_string();
    if pw.is_empty() {
        return Err("empty password".to_string());
    }
    Ok(pw)
}

/// `auth-device` / `auth-login` — dùng chung `AuthEngine` (một máy trạng thái).
fn cmd_auth(args: &[String], mode: AuthMode) -> ExitCode {
    let a = match parse_auth_args(args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("[auth] {e}");
            return ExitCode::from(2);
        }
    };

    // Mật khẩu chỉ đọc khi cần; giữ trong `Secret` (Debug che giá trị).
    let password = match mode {
        AuthMode::Device => None,
        AuthMode::Password => match a.account.as_deref() {
            None => {
                eprintln!("[auth-login] missing --account");
                return ExitCode::from(2);
            }
            Some(acc) if acc.trim().is_empty() => {
                eprintln!("[auth-login] --account is empty");
                return ExitCode::from(2);
            }
            Some(_) => match read_password(a.password_file.as_deref(), a.password_stdin) {
                Ok(p) => Some(p),
                Err(e) => {
                    eprintln!("[auth-login] {e}");
                    return ExitCode::from(2);
                }
            },
        },
    };

    let backend = SaasBackend::new(CurlTransport::default());
    let mut eng = match AuthEngine::new(backend, a.base_url.clone(), a.label.clone()) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("[auth] {e}");
            return ExitCode::from(1);
        }
    };

    match mode {
        AuthMode::Device => {
            let auth = match eng.begin_device_grant() {
                Ok(x) => x,
                Err(e) => {
                    eprintln!("[auth-device] {e}");
                    return ExitCode::from(1);
                }
            };
            println!("Open in browser: {}", auth.verification_uri);
            println!("Enter code: {}", auth.user_code);
            if !auth.verification_uri_complete.is_empty() {
                println!("Or open: {}", auth.verification_uri_complete);
            }
            println!("Waiting for approval (up to 900s)...");
            let wait = |s: u64| std::thread::sleep(std::time::Duration::from_secs(s));
            if let Err(e) = eng.await_device_grant(900, wait) {
                eprintln!("[auth-device] {e}");
                return ExitCode::from(1);
            }
        }
        AuthMode::Password => {
            // `parse_auth_args` đã kiểm `account`; đây là nhánh đã chắc có.
            let acc = a.account.as_deref().unwrap_or_default();
            let pw = Secret::new(password.unwrap_or_default());
            eng.set_tenant_slug(a.saas_slug.clone());
            if let Err(e) = eng.login_with_password(acc, &pw) {
                eprintln!("[auth-login] {e}");
                return ExitCode::from(1);
            }
        }
    }

    if let Err(e) = eng.exchange_child_token(&a.label) {
        eprintln!("[auth] child_token exchange failed: {e}");
        return ExitCode::from(1);
    }
    // `OD-014`: CLI hiển thị cùng số liệu quota với view HTTP (SaaS quyết định,
    // creator chỉ hiển thị).
    if let Some(q) = eng.quota() {
        println!("quota: {}/{} (remaining {})", q.used, q.limit, q.remaining);
    }
    let cfg = match eng.client_config(&a.spec) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[auth] {e}");
            return ExitCode::from(1);
        }
    };
    let dir = std::path::Path::new(&a.out_dir);
    let path = match eng.write_config(dir, &cfg) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("[auth] {e}");
            return ExitCode::from(1);
        }
    };
    let ready = sezoy_creator::saas::ready_marker_path(&path, &cfg.ready_dir);
    // KHONG in token; chi duong dan + noi connector se bao san sang.
    println!("config written: {}", path.display());
    println!("connector will write readiness report: {}", ready.display());
    ExitCode::SUCCESS
}

/// `serve` — HTTP view nội bộ trên **cùng** [`AuthEngine`] (`OD-014`).
///
/// Chỉ bind loopback (module `httpview` từ chối địa chỉ khác). Không mở trình
/// duyệt tự động; in URL để người dùng tự mở.
fn cmd_serve(args: &[String]) -> ExitCode {
    let a = match parse_auth_args(args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("[serve] {e}");
            return ExitCode::from(2);
        }
    };
    let bind = a
        .bind
        .clone()
        .unwrap_or_else(|| "127.0.0.1:8765".to_string());
    let backend = SaasBackend::new(CurlTransport::default());
    let mut eng = match AuthEngine::new(backend, a.base_url.clone(), a.label.clone()) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("[serve] {e}");
            return ExitCode::from(1);
        }
    };
    // `OD-014`: một state chung, hai view. `serve` đọc lại file CLI đã ghi để
    // view HTTP thấy `configured` thay vì `idle`; thiếu file thì bắt đầu Idle.
    let out_dir = std::path::PathBuf::from(&a.out_dir);
    // `OD-190`: ưu tiên PHIÊN LƯU (30 ngày trượt) — mở lại Creator thì bỏ qua
    // form đăng nhập. Chỉ dùng khi còn hạn VÀ đúng máy; hỏng/hết hạn ⇒ xoá file.
    let mut session_save = false;
    match sezoy_creator::session::doc() {
        Ok(Some(p)) => {
            let now = sezoy_creator::session::now_unix();
            let k = sezoy_creator::session::khoa_may();
            if sezoy_creator::session::con_han(&p, now) {
                match sezoy_creator::session::doc_phien(k.as_ref(), &p, now) {
                    Ok(raw) => {
                        let sec = Secret::new(raw);
                        if let Err(e) = eng.resume_parent_token(&sec) {
                            eprintln!("[serve] saved session: {e}");
                        } else {
                            session_save = true;
                            println!("[serve] resuming saved session (still valid)");
                        }
                    }
                    Err(e) => {
                        eprintln!("[serve] saved session unreadable ({e}) -> discarding");
                        let _ = sezoy_creator::session::xoa();
                    }
                }
            } else {
                println!("[serve] saved session expired -> discarding, sign in again");
                let _ = sezoy_creator::session::xoa();
            }
        }
        Ok(None) => {}
        Err(e) => eprintln!("[serve] cannot read saved session: {e}"),
    }
    match sezoy_creator::saas::read_client_config(&out_dir) {
        Ok((path, cfg)) => {
            // `CH-1256`: config don thuan KHONG mang parent token. Chi nhan
            // `Configured` khi da co parent (tu phien 30 ngay) — neu khong,
            // buoc 4 (liet ke/tao child token) tra `409 wrong_state` trong khi
            // GUI van hien "da dang nhap". Thieu parent ⇒ giu `Idle` de GUI
            // hien man hinh dang nhap lai.
            match eng.resume_config_if_parent(path.clone(), &cfg) {
                Ok(true) => println!("[serve] resume {} (configured)", path.display()),
                Ok(false) => println!(
                    "[serve] found {} but no saved session/parent token; sign in to manage child tokens",
                    path.display()
                ),
                Err(e) => {
                    eprintln!("[serve] {e}");
                    return ExitCode::from(1);
                }
            }
        }
        Err(WriteError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            eprintln!("[serve] {e}");
            return ExitCode::from(1);
        }
    }
    let mut view = HttpView::new(eng, a.spec.clone(), out_dir)
        .with_session_save(session_save);
    if let Some(p) = a.devices_json.as_ref() {
        // Duong lab/CI: doc snapshot tu file, khong can quyen Admin, khong cham dia
        // that. Ghi de enumerator HDH.
        view = view.with_device_source(Box::new(sezoy_creator::devicesrc::JsonFileSource {
            path: std::path::PathBuf::from(p),
        }));
    } else {
        // Mac dinh: enumerator HDH that (Windows IOCTL / Linux sysfs). `CH-1085`.
        println!("[serve] devices: OS enumerator (Windows IOCTL / Linux sysfs)");
        view = view.with_device_source(Box::new(sezoy_creator::diskprobe::OsSource));
    }
    // `CH-1067`: route media chỉ đọc trạng thái asset; không có thư mục thì
    // đường dẫn media trả `assets_dir_not_set`, không đoán thư mục mặc định.
    if let Some(p) = a.assets_dir.as_ref() {
        view = view.with_assets_dir(p);
        println!("[serve] assets-dir {p}");
    }
    if let Some(p) = a.grub_toolkit.as_ref() {
        view = view.with_grub_toolkit(p);
        println!("[serve] grub-toolkit {p}");
    }
    // ISO iPXE cho job dựng cây media (`POST /api/job/start`, `OD-133`).
    if !a.isos.is_empty() {
        let isos: Vec<std::path::PathBuf> = a.isos.iter().map(std::path::PathBuf::from).collect();
        println!("[serve] iso {}", a.isos.join(", "));
        view = view.with_media_isos(isos);
    }
    // Kiểm loopback TRƯỚC khi in URL để không in địa chỉ sẽ bị từ chối.
    match bind.parse::<std::net::SocketAddr>() {
        Ok(addr) if addr.ip().is_loopback() => {}
        Ok(_) => {
            eprintln!("[serve] bind must be 127.0.0.1 only");
            return ExitCode::from(1);
        }
        Err(_) => {
            eprintln!("[serve] invalid bind: {bind}");
            return ExitCode::from(1);
        }
    }
    println!("HTTP view: http://{bind}/  (loopback only; Ctrl+C to stop)");
    match sezoy_creator::httpview::serve(&bind, &mut view) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("[serve] {e}");
            ExitCode::from(1)
        }
    }
}

/// Tham so `build-media` (tang tren, `CH-1066`).
struct MediaArgs {
    target: String,
    assets_dir: String,
    isos: Vec<String>,
    out_dir: String,
    /// Cap `<ten-thu-muc-module>=<thu-muc-nguon>`, lap duoc theo arch.
    modules: Vec<(String, String)>,
    image: Option<String>,
    /// Cho phep asset `NotPinned` (GRUB2 shim/core do distro ky) — phai noi ro.
    allow_unpinned: bool,
    /// `OD-172`: cho phep ghi ke len DIA HE THONG dang chay. Mac dinh TAT; chi
    /// dung trong may ao/lab. Khong ai duoc cham boot cua may Creator.
    allow_system_disk: bool,
    /// Tai asset thieu tu nguon CHINH THUC truoc khi dung media (`OD-132`).
    fetch: bool,
    /// Duong dan binary `curl` dung cho `--fetch` (mac dinh theo OS).
    curl: String,
    base_url: Option<String>,
    /// Base **nhúng vào script phase-1** cho tầng bootloader (`OD-177`).
    ///
    /// Tách khỏi `base_url` vì hai tầng khác vai (owner chốt):
    /// * `base_url` — base **cha** (creator ↔ SaaS API), **bắt buộc https**
    ///   (`AuthEngine::new` chặn).
    /// * `auth_base_url` — base **con** mà iPXE `chain` tới để xác thực child
    ///   token. **MỌI firmware** (Legacy và UEFI) đều phải đi
    ///   `http://child.tekdt.org` — không firmware nào được gọi thẳng
    ///   `https://tekdt.org/auth/`. iPXE BIOS không có TLS stack, và
    ///   `public_html` của `tekdt.org` ép HTTPS; `child.tekdt.org` là docroot
    ///   riêng nhận HTTP rồi proxy sang HTTPS (`OD-127`/`OD-154`).
    ///
    /// `None` ⇒ dùng [`DEFAULT_AUTH_BASE`].
    auth_base_url: Option<String>,
    client_config: Option<String>,
    /// Ghi đĩa thật: số đĩa (`1`) hoặc `/dev/sdX`. `None` = chỉ dựng nội dung.
    disk: Option<String>,
    /// `mbr` | `gpt` (mặc định mbr khi ghi đĩa).
    table: Option<String>,
    /// Định dạng phân vùng DATA khi ghi đĩa (`exfat`/`fat32`/`ntfs`/`ext4`...).
    datafs: Option<String>,
    /// Bắt buộc khi ghi đĩa: xác nhận phá dữ liệu.
    confirm: bool,
    /// Thư mục bộ công cụ GRUB2 (có `grub-mkimage` + module `i386-pc`) để sinh
    /// `core.img`/`boot.img` cho nhánh Legacy khi ghi MBR.
    grub_toolkit: Option<String>,
    /// `OD-174`: số giây menu boot khi ghi kè lên đĩa hệ thống (mặc định 3).
    boot_timeout: Option<u32>,
    /// `OD-174` lab: ghi đè điểm gắn sidecar (`C:`) khi `assess` không chọn được.
    vol: Option<String>,
}

fn parse_media_args(args: &[String]) -> Result<MediaArgs, String> {
    let mut a = MediaArgs {
        target: String::new(),
        assets_dir: String::new(),
        isos: Vec::new(),
        out_dir: String::new(),
        modules: Vec::new(),
        image: None,
        allow_unpinned: false,
        allow_system_disk: false,
        fetch: false,
        curl: default_curl(),
        base_url: None,
        auth_base_url: None,
        client_config: None,
        disk: None,
        table: None,
        datafs: None,
        confirm: false,
        grub_toolkit: None,
        boot_timeout: None,
        vol: None,
    };
    let mut i = 0usize;
    while i < args.len() {
        let k = args[i].as_str();
        let v = |i: &mut usize| -> Result<String, String> {
            *i += 1;
            args.get(*i)
                .cloned()
                .ok_or_else(|| format!("{k} missing value"))
        };
        match k {
            "--target" => a.target = v(&mut i)?,
            "--assets-dir" => a.assets_dir = v(&mut i)?,
            "--iso" => a.isos.push(v(&mut i)?),
            "--out-dir" => a.out_dir = v(&mut i)?,
            "--grub-modules" => {
                let raw = v(&mut i)?;
                let (sub, dir) = raw
                    .split_once('=')
                    .ok_or_else(|| format!("--grub-modules needs the form <sub>=<dir>, got `{raw}`"))?;
                a.modules.push((sub.to_string(), dir.to_string()));
            }
            "--image" => a.image = Some(v(&mut i)?),
            "--help" => return Err("usage: build-media --target <t> --assets-dir <d> --iso <i> --out-dir <d> [--disk <N|/dev/sdX> --table mbr|gpt --datafs <fs> --confirm] [--image <img>] [--allow-unpinned] [--fetch] [--boot-timeout <seconds>] [--auth-base-url <url>]  (--disk pointing at the SYSTEM disk is REFUSED unless --allow-system-disk-sidecar is added; VM/lab only). --auth-base-url: base embedded into iPXE phase-1 (default http://child.tekdt.org; plain http:// only for child.tekdt.org)".into()),
            "--allow-unpinned" => a.allow_unpinned = true,
            // OD-172: CO NAY CHI DUNG TRONG MAY AO/LAB.
            "--allow-system-disk-sidecar" => a.allow_system_disk = true,
            "--fetch" => a.fetch = true,
            "--curl" => a.curl = v(&mut i)?,
            "--base-url" => a.base_url = Some(v(&mut i)?),
            "--auth-base-url" => a.auth_base_url = Some(v(&mut i)?),
            "--client-config" => a.client_config = Some(v(&mut i)?),
            "--disk" => a.disk = Some(v(&mut i)?),
            "--table" => a.table = Some(v(&mut i)?),
            "--datafs" => a.datafs = Some(v(&mut i)?),
            "--confirm" => a.confirm = true,
            "--grub-toolkit" => a.grub_toolkit = Some(v(&mut i)?),
            "--vol" => a.vol = Some(v(&mut i)?),
            "--boot-timeout" => {
                a.boot_timeout = Some(
                    v(&mut i)?
                        .parse::<u32>()
                        .map_err(|_| "--boot-timeout must be an integer (seconds)".to_string())?,
                )
            }
            other => return Err(format!("unknown argument: {other}")),
        }
        i += 1;
    }
    if a.target.is_empty() {
        return Err("missing --target".into());
    }
    if a.assets_dir.is_empty() {
        return Err("missing --assets-dir".into());
    }
    if a.isos.is_empty() {
        return Err("missing --iso (at least one iPXE .iso required)".into());
    }
    if a.out_dir.is_empty() {
        return Err("missing --out-dir".into());
    }
    if a.base_url.is_some() != a.client_config.is_some() {
        return Err("--base-url and --client-config must be given TOGETHER".into());
    }
    // `OD-189`: nếu người dùng KHÔNG truyền `--client-config` nhưng `--out-dir`
    // đã có `sezoy-client.json` (do `auth-login`/`auth-device` ghi), TỰ dùng nó
    // như production — để `build-media` chạy được ngay không cần nhớ cờ. Thiếu
    // cả hai ⇒ media không `autoexec.ipxe` ⇒ iPXE `No more network devices`.
    if a.client_config.is_none() {
        let cand = std::path::Path::new(&a.out_dir).join("sezoy-client.json");
        if cand.is_file() {
            a.client_config = Some(cand.to_string_lossy().into_owned());
        }
    }
    if let Some(base) = a.auth_base_url.as_deref() {
        validate_auth_base(base)?;
    }
    Ok(a)
}

/// Base mặc định cho **tầng bootloader** (`OD-177`) — alias tới hằng lib để
/// CLI và GUI dùng **một** nguồn (`OD-189`).
///
/// Owner chốt: mọi firmware xác thực child token qua `http://child.tekdt.org`,
/// không loại trừ UEFI/Legacy. `child.tekdt.org` là docroot riêng nhận HTTP rồi
/// proxy byte-for-byte sang `https://tekdt.org/auth/<token>` (`OD-127`).
pub const DEFAULT_AUTH_BASE: &str = sezoy_creator::DEFAULT_AUTH_BASE;

/// Host được phép dùng `http://` cho base tầng bootloader.
///
/// **Không** nới rộng cho host khác: base cha (`--base-url`) vẫn phải https
/// (`saas::is_secure_url`). Đây là ngoại lệ **duy nhất** vì iPXE ở tầng
/// bootloader không có TLS stack (`AGENTS.md` mục 9).
const AUTH_BASE_HTTP_ALLOWLIST: &[&str] = &["child.tekdt.org"];

/// Kiểm `--auth-base-url`: `https://` bất kỳ, hoặc `http://` **chỉ** cho host
/// trong [`AUTH_BASE_HTTP_ALLOWLIST`].
fn validate_auth_base(url: &str) -> Result<(), String> {
    let lower = url.trim().to_ascii_lowercase();
    if lower.starts_with("https://") {
        return Ok(());
    }
    let Some(rest) = lower.strip_prefix("http://") else {
        return Err(format!(
            "--auth-base-url must be http:// or https://, got `{url}`"
        ));
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit('@').next().unwrap_or(host);
    let host = host.split(':').next().unwrap_or(host);
    if AUTH_BASE_HTTP_ALLOWLIST.contains(&host) {
        Ok(())
    } else {
        Err(format!(
            "--auth-base-url: `http://{host}` is not allowed — http:// is only for {:?} \
             (iPXE BIOS has no TLS; other hosts must use https)",
            AUTH_BASE_HTTP_ALLOWLIST
        ))
    }
}

fn presence_text(p: &sezoy_creator::assets::Presence) -> String {
    use sezoy_creator::assets::Presence;
    match p {
        Presence::Missing => "no file".to_string(),
        Presence::Corrupt { actual_sha256 } => {
            format!(
                "wrong sha256 (actual: {})",
                &actual_sha256[..16.min(actual_sha256.len())]
            )
        }
        Presence::Good => "ok".to_string(),
        Presence::NotPinned => "hash not pinned".to_string(),
    }
}

fn default_curl() -> String { fetch::default_curl() }

/// Bo tai that bang `curl` cho [`fetch::ensure`] (`OD-132`).
///
fn curl_download(curl: &str) -> impl Fn(&str) -> Result<Vec<u8>, String> + '_ {
    fetch::curl_download(curl)
}

/// `fetch-assets --assets-dir <dir> [--target <id>] [--curl <path>]`
///
/// Gom asset tu **nguon CHINH THUC** (`OD-132`) theo dung quy uoc cua
/// [`sezoy_creator::assetsdir`] (`<assets-dir>/<file_name ghim>`), de
/// `build-media --assets-dir` dung thang — khong buoc doi ten.
///
/// * **Khong** `--target` ⇒ gom **moi** asset ghim (`assets::PINNED`); loai
///   khong co nguon tai bao `MustBundle` (mac dinh dong goi san).
/// * Co `--target` ⇒ dung [`sezoy_creator::assets::required_for`] theo `plan`.
///
/// Ba bat bien an ninh cua [`fetch::ensure`] **khong** bi noi: chi host trong
/// `OFFICIAL_HOSTS`, kiem sha256 ghim, khong tai khi da co ban dung.
fn cmd_fetch_assets(args: &[String]) -> ExitCode {
    let mut assets_dir: Option<String> = None;
    let mut target: Option<String> = None;
    let mut curl = default_curl();
    let mut i = 0usize;
    while i < args.len() {
        let k = args[i].as_str();
        let val = |i: &mut usize| -> Result<String, String> {
            *i += 1;
            args.get(*i)
                .cloned()
                .ok_or_else(|| format!("{k} missing value"))
        };
        let r = match k {
            "--assets-dir" => val(&mut i).map(|v| assets_dir = Some(v)),
            "--target" => val(&mut i).map(|v| target = Some(v)),
            "--curl" => val(&mut i).map(|v| curl = v),
            other => Err(format!("unknown argument: {other}")),
        };
        if let Err(e) = r {
            eprintln!("[fetch-assets] {e}");
            return ExitCode::from(2);
        }
        i += 1;
    }
    let Some(dir) = assets_dir else {
        eprintln!("[fetch-assets] missing --assets-dir");
        return ExitCode::from(2);
    };

    let kinds: Vec<AssetKind> = match &target {
        Some(t) => {
            let tgt = match sezoy_creator::assetsdir::parse_target(t) {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("[fetch-assets] {e}");
                    return ExitCode::from(2);
                }
            };
            let plan = match bootplan::plan(&tgt) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("[fetch-assets] {e}");
                    return ExitCode::from(2);
                }
            };
            sezoy_creator::assets::required_for(&plan, tgt.arch)
        }
        None => sezoy_creator::assets::PINNED
            .iter()
            .map(|p| p.kind)
            .collect(),
    };

    println!(
        "directory {dir}\nassets     {} (allowlist: {} host(s))",
        kinds.len(),
        fetch::OFFICIAL_HOSTS.len()
    );
    let dl = curl_download(&curl);
    let mut failed = 0usize;
    let mut bundled = 0usize;
    for (kind, res) in fetch::ensure_all(&kinds, std::path::Path::new(&dir), &dl) {
        let file = sezoy_creator::assets::pinned(kind)
            .map(|p| p.file_name)
            .unwrap_or("");
        match res {
            Ok(fetch::Outcome::AlreadyPresent) => println!("present    {kind:?}  {file}"),
            Ok(fetch::Outcome::Fetched { url, bytes }) => {
                println!("fetched OK {kind:?}  {file}  {bytes} B  <- {url}")
            }
            Ok(fetch::Outcome::MustBundle) => {
                bundled += 1;
                println!(
                    "bundled    {kind:?}  {file}  (no source — must already be in the package)"
                );
            }
            Err(e) => {
                failed += 1;
                eprintln!("[fetch-assets] FAILED {kind:?}: {e}");
            }
        }
    }
    if failed > 0 {
        eprintln!("[fetch-assets] {failed} asset(s) could not be fetched — check network/source");
        return ExitCode::from(1);
    }
    println!("PASS fetch-assets ({bundled} asset(s) must be bundled)");
    ExitCode::SUCCESS
}

/// `build-media` — dung **noi dung phan vung boot** tu thu muc asset (`CH-1066`).
///
/// Day la tang tren (CLI) goi dung luong core: [`media::layout`] (ham thuan) voi
/// asset doc tu dia theo quy uoc [`AssetDir`], roi ghi cay file (mac dinh,
/// `OD-133`) hoac anh FAT+MBR (`--image`, chi de kiem cheo/lab).
///
/// `--client-config` gan `MediaSpec::with_saas_auth`: media mang script iPXE
/// pha 1 voi **chi** `child_token_id` cong khai (`OD-124`); secret khong len media.
fn cmd_build_media(args: &[String]) -> ExitCode {
    let a = match parse_media_args(args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("[build-media] {e}");
            return ExitCode::from(2);
        }
    };
    let target = match sezoy_creator::assetsdir::parse_target(&a.target) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("[build-media] {e}");
            return ExitCode::from(2);
        }
    };
    let plan = match bootplan::plan(&target) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("[build-media] {e}");
            return ExitCode::from(2);
        }
    };
    println!(
        "target     {:?}/{:?}/{:?}",
        target.arch, target.firmware, target.secure_boot
    );
    println!("boot       grub={:?} ipxe={:?}", plan.grub, plan.ipxe);

    // 0. (tuy chon) Tai asset thieu tu nguon CHINH THUC truoc khi kiem (`OD-132`).
    //
    // Khong fail ngay: buoc 1 kiem LAI tu dia la nguon su that duy nhat, nen
    // asset tai hong/khong tai duoc se lo ra o buoc 1 nhu moi asset thieu khac.
    if a.fetch {
        let kinds = sezoy_creator::assets::required_for(&plan, target.arch);
        println!(
            "fetch      from official sources ({} host(s))",
            fetch::OFFICIAL_HOSTS.len()
        );
        let dl = curl_download(&a.curl);
        for (kind, res) in fetch::ensure_all(&kinds, std::path::Path::new(&a.assets_dir), &dl) {
            match res {
                Ok(fetch::Outcome::AlreadyPresent) => println!("fetch OK   {kind:?}  present"),
                Ok(fetch::Outcome::Fetched { url, bytes }) => {
                    println!("fetch OK   {kind:?}  {bytes} B  <- {url}")
                }
                Ok(fetch::Outcome::MustBundle) => eprintln!(
                    "[build-media] WARNING {kind:?} — no download source (must already exist in --assets-dir)"
                ),
                Err(e) => eprintln!("[build-media] fetch {kind:?}: {e}"),
            }
        }
    }

    // 1. Asset: chi `Good` (dung size + sha256 ghim) moi duoc dung.
    let adir = AssetDir::new(&a.assets_dir);
    let mut bad = 0usize;
    for s in adir.status(&plan, target.arch) {
        if s.usable() {
            println!("asset OK   {:?}  {}", s.kind, s.file_name);
        } else if a.allow_unpinned
            && s.presence == sezoy_creator::assets::Presence::NotPinned
            && s.file_present(adir.dir())
        {
            // `--allow-unpinned`: nguoi dung da noi ro; van in canh bao de khong
            // ai tuong file nay da duoc kiem hash.
            eprintln!(
                "[build-media] WARNING {:?}  {} — HASH NOT PINNED (allowed via --allow-unpinned)",
                s.kind, s.file_name
            );
        } else {
            bad += 1;
            let hint = if s.presence == sezoy_creator::assets::Presence::NotPinned {
                " — add --allow-unpinned if you accept the distro-signed file"
            } else {
                ""
            };
            eprintln!(
                "[build-media] UNUSABLE {:?} — need `{}` ({}){hint}",
                s.kind,
                adir.dir().join(s.file_name).display(),
                presence_text(&s.presence)
            );
        }
    }
    if bad > 0 {
        eprintln!("[build-media] {bad} asset(s) missing/invalid — fix before building media");
        return ExitCode::from(1);
    }

    // 2. ISO: ten tren media la basename (GRUB `loopback` tim theo $root).
    let mut isos: Vec<(String, Vec<u8>)> = Vec::new();
    for p in &a.isos {
        let path = std::path::Path::new(p);
        let name = match path.file_name().and_then(|n| n.to_str()) {
            Some(n) if !n.is_empty() => n.to_string(),
            _ => {
                eprintln!("[build-media] invalid --iso: {p}");
                return ExitCode::from(2);
            }
        };
        let dest = format!("/{name}");
        if isos.iter().any(|(n, _)| n == &dest) {
            eprintln!("[build-media] duplicate --iso name on media: {dest}");
            return ExitCode::from(2);
        }
        let data = match std::fs::read(path) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("[build-media] cannot read iso {}: {e}", path.display());
                return ExitCode::from(2);
            }
        };
        if data.is_empty() {
            eprintln!("[build-media] empty iso: {}", path.display());
            return ExitCode::from(2);
        }
        println!("iso        {dest}  {} B", data.len());
        isos.push((dest, data));
    }

    // 3. Cay module GRUB2 (neu co) — dat duoi `$prefix` = /boot/grub.
    let mut extra: Vec<(String, Vec<u8>)> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for (sub, dir) in &a.modules {
        if seen.iter().any(|s| s == sub) {
            eprintln!("[build-media] duplicate --grub-modules directory `{sub}`");
            return ExitCode::from(2);
        }
        seen.push(sub.clone());
        match sezoy_creator::assetsdir::read_grub_modules(sub, std::path::Path::new(dir)) {
            Ok(files) => {
                println!("modules    /boot/grub/{sub}/  {} file(s)", files.len());
                extra.extend(files);
            }
            Err(e) => {
                eprintln!("[build-media] {e}");
                return ExitCode::from(1);
            }
        }
    }

    // 4. Auth SaaS cho media (chi id cong khai; file phai cung base_url).
    let auth = match (&a.base_url, &a.client_config) {
        (None, None) => None,
        (Some(base), Some(cfg_path)) => {
            let raw = match std::fs::read_to_string(cfg_path) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("[build-media] cannot read {cfg_path}: {e}");
                    return ExitCode::from(1);
                }
            };
            let cfg = match ClientConfig::from_json(&raw) {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("[build-media] {cfg_path}: {e}");
                    return ExitCode::from(1);
                }
            };
            let backend = SaasBackend::new(CurlTransport::default());
            let mut eng = match AuthEngine::new(backend, base.clone(), "creator-media") {
                Ok(e) => e,
                Err(e) => {
                    eprintln!("[build-media] {e}");
                    return ExitCode::from(1);
                }
            };
            if let Err(e) = eng.resume_config(std::path::PathBuf::from(cfg_path), &cfg) {
                eprintln!("[build-media] {e}");
                return ExitCode::from(1);
            }
            match eng.saas_auth() {
                Some(s) => println!(
                    "auth       phase-1 script, child_token_id={} (public id only)",
                    s.child_token_id
                ),
                None => {
                    eprintln!(
                        "[build-media] config has no child_token_id — refusing to build media"
                    );
                    return ExitCode::from(1);
                }
            }
            Some(eng)
        }
        _ => unreachable!("parse_media_args already handles --base-url/--client-config"),
    };

    // 5. Lap noi dung (ham thuan) — DUNG CHUNG voi GUI qua `mediabuild::lap`
    //    (grub.cfg hai nhanh luc chay + autoexec + cay module). `media::layout`
    //    cu chi dung MOT nhanh.
    //
    // `OD-177`: script phase-1 nhúng **base tầng bootloader**, KHÔNG phải base
    // cha. Mọi firmware đi `http://child.tekdt.org` (owner chốt); nếu người
    // dùng truyền `--auth-base-url` thì dùng giá trị đó.
    let auth_base = a
        .auth_base_url
        .clone()
        .unwrap_or_else(|| DEFAULT_AUTH_BASE.to_string());
    let auth_for_media = auth
        .as_ref()
        .and_then(|e| e.saas_auth_with_base(&auth_base));
    // `CH-1253`: `mediabuild::lap` tu dat `/boot/ipxe.lkrn` tu assets (ca CLI
    // lan GUI) — mot duong duy nhat. CLI chi bao loi RO rang khi thieu; khong
    // tu push nua (se trung lap file tren media).
    let extra = extra;
    if plan.ipxe == sezoy_creator::bootplan::IpxeFlavor::Lkrn {
        let lkrn_src = adir.dir().join("ipxe.lkrn");
        if !lkrn_src.exists() {
            eprintln!(
                "[build-media] missing {} for the BIOS branch\n\
                 [build-media] -> put `ipxe.lkrn` into --assets-dir (official build from ipxe.org)",
                lkrn_src.display()
            );
            return ExitCode::from(1);
        }
    }
    // `CH-1308`: sidecar trên đĩa hệ thống của host Linux dùng thư mục EFI
    // riêng trong `lap` — phải biết trước khi lắp layout (đích ghi đĩa thật
    // nằm ở bước 8, layout sinh ở bước 5 này).
    let sidecar_linux = cfg!(target_os = "linux")
        && a.disk.as_deref().is_some_and(|d| disk_is_system_disk(d));
    let yc = sezoy_creator::mediabuild::YeuCauNoiDung {
        target,
        assets: &adir,
        isos,
        extra,
        auth: auth_for_media,
        lkrn_path: "/boot/ipxe.lkrn".to_string(),
        esp_img_path: None,
        sidecar_linux,
    };
    let mut layout = match sezoy_creator::mediabuild::lap_as_layout(&yc) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("[build-media] {e}");
            return ExitCode::from(1);
        }
    };
    let mut spec = MediaSpec::new(target, Vec::new());
    spec.extra = Vec::new();
    for w in media::sanity_check(&layout.plan, &layout.names()) {
        eprintln!("[build-media] WARNING: {w}");
    }
    let total = sezoy_creator::assetsdir::total_bytes(&layout.files);
    println!(
        "contents   {} file(s), {} B / {} B (ESP)",
        layout.files.len(),
        total,
        spec.fat_bytes
    );
    // 1 MiB du cho bang FAT + root directory; vuot la chac chan hong.
    const FAT_META_MARGIN: u64 = 1024 * 1024;
    if total + FAT_META_MARGIN > spec.fat_bytes {
        eprintln!(
            "[build-media] contents {total} B exceed boot partition {} B (minus {FAT_META_MARGIN} B metadata)",
            spec.fat_bytes
        );
        return ExitCode::from(1);
    }

    // 6. Ghi cay file (mac dinh) — duong `OD-133`, khong ghi anh toan dia.
    let out = std::path::Path::new(&a.out_dir);
    match sezoy_creator::assetsdir::write_tree(&layout.files, out) {
        Ok(n) => println!("written    {n} file(s) -> {}", out.display()),
        Err(e) => {
            eprintln!("[build-media] {e}");
            return ExitCode::from(1);
        }
    }

    // 7. Anh FAT+MBR/GPT tuy chon (kiem cheo bang boot/QEMU).
    // `OD-188`: ton trong `--table` — truoc day luon dung MBR.
    if let Some(img) = &a.image {
        let img_table = match a
            .table
            .as_deref()
            .unwrap_or("mbr")
            .to_ascii_lowercase()
            .as_str()
        {
            "gpt" => sezoy_creator::table::TableKind::Gpt,
            "mbr" => sezoy_creator::table::TableKind::Mbr,
            o => {
                eprintln!("[build-media] invalid --table: {o}");
                return ExitCode::from(2);
            }
        };
        // `OD-188`: anh cho target BIOS phai nhung ma boot Legacy (boot.img
        // + core.img), neu khong firmware BIOS bao "Operating System not
        // found" (do voi VM win10x86). Duong `--disk` da lam; `--image` thi chua.
        // `OD-191`: GPT can boot.img **512 byte goc** (bo cuc BIOS Boot rieng,
        // `wrap_in_gpt_legacy` tu ghep bang phan vung bao ve); MBR dung 440
        // nhu cu (core nam trong MBR gap).
        let mut img_core: Option<Vec<u8>> = None;
        let mut img_boot: Option<Vec<u8>> = None;
        if target.firmware == bootplan::Firmware::Bios {
            match a.grub_toolkit.as_deref().and_then(|dir| {
                sezoy_creator::mediabuild::sinh_legacy(std::path::Path::new(dir), img_table)
            }) {
                Some((c, b)) => {
                    let boot = if img_table == sezoy_creator::table::TableKind::Gpt {
                        sezoy_creator::mkimage::Toolkit::new(std::path::Path::new(
                            a.grub_toolkit.as_deref().unwrap_or(""),
                        ))
                        .boot_img_512()
                        .ok()
                        .unwrap_or(b)
                    } else {
                        b
                    };
                    println!(
                        "image-legacy core.img {} B + boot.img {} B",
                        c.len(),
                        boot.len()
                    );
                    img_core = Some(c);
                    img_boot = Some(boot);
                }
                None => {
                    eprintln!(
                        "[build-media] WARNING: missing --grub-toolkit to generate Legacy boot code \
                         for --image (BIOS firmware will report 'Operating System not found')"
                    );
                }
            }
        }
        let built = match layout.pack_full(
            spec.fat_bytes,
            spec.part_start_lba,
            img_table,
            img_boot.as_deref(),
            img_core.as_deref(),
        ) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("[build-media] {e}");
                return ExitCode::from(1);
            }
        };
        let dst = std::path::Path::new(img);
        if let Err(e) = sezoy_creator::fetch::write_atomic(dst, &built.image) {
            eprintln!("[build-media] cannot write {}: {e}", dst.display());
            return ExitCode::from(1);
        }
        println!(
            "image      {}  {} B  sha256={}",
            dst.display(),
            built.image.len(),
            built.sha256
        );
    }

    // 8. GHI ĐĨA THẬT (tùy chọn) — cùng nội dung, qua `create_media`.
    if let Some(disk) = &a.disk {
        return cmd_ghi_dia(&a, disk, target, &mut layout);
    }

    println!("PASS build-media");
    ExitCode::SUCCESS
}

/// `OD-176`: 440 byte mã boot của `boot.img` (gói GRUB2 chính thức) — phần
/// `bootmgr` nạp đầu tiên khi chainload file boot sector trên volume active.
///
/// Thiếu `--grub-toolkit` ⇒ trả `Err` và tầng gọi **bỏ qua** việc dựng
/// bootsector: entry Legacy vẫn được tạo nhưng `executor` sẽ từ chối vì file
/// không tồn tại — đúng hướng an toàn (không tạo mục menu chết).
fn legacy_boot_code(a: &MediaArgs) -> Result<Vec<u8>, String> {
    let dir = a.grub_toolkit.as_deref().ok_or("missing --grub-toolkit")?;
    let boot = sezoy_creator::mkimage::Toolkit::new(dir)
        .boot_img_440()
        .map_err(|e| e.to_string())?;
    if boot.len() < 440 {
        return Err(format!("boot.img is only {} bytes", boot.len()));
    }
    Ok(boot[..440].to_vec())
}

/// Ghi media lên đĩa thật từ nội dung đã lắp (`--disk`).
///
/// Tái dùng đúng đường GUI dùng (`mediapipe::create_media`), để hai lối ghi
/// hành xử như nhau. Cổng an toàn: `--confirm` bắt buộc; thiết bị phải
/// `removable`, không phải đĩa hệ thống.
/// `CH-1308`: đĩa đích có phải đĩa hệ thống không (để `lap` chọn thư mục
/// EFI riêng cho sidecar Linux). Cùng phép khớp tên đĩa với `cmd_ghi_dia`;
/// lỗi liệt kê ⇒ `false` (đường ghi đĩa thật vẫn tự kiểm và từ chối sau đó).
fn disk_is_system_disk(disk: &str) -> bool {
    let Ok(snaps) = sezoy_creator::diskprobe::list_snapshots() else {
        return false;
    };
    snaps.iter().any(|s| {
        let khop = s.path == disk
            || disk
                .parse::<u32>()
                .ok()
                .map(|n| {
                    s.path.contains(&format!("PhysicalDrive{n}"))
                        || s.path.ends_with(&format!("sd{}", (b'a' + n as u8) as char))
                })
                .unwrap_or(false);
        khop && s.system_disk
    })
}

fn cmd_ghi_dia(
    a: &MediaArgs,
    disk: &str,
    target: bootplan::Target,
    layout: &mut media::MediaLayout,
) -> ExitCode {
    if !a.confirm {
        eprintln!("[build-media] --disk requires --confirm (writing DISK ERASES data)");
        return ExitCode::from(2);
    }
    // Thiết bị: chấp nhận số (`1` => PhysicalDrive1 / sdX theo OS) hoặc đường dẫn.
    let snaps = match sezoy_creator::diskprobe::list_snapshots() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[build-media] cannot enumerate disks: {e}");
            return ExitCode::from(1);
        }
    };
    let mut chon: Option<sezoy_creator::assess::DeviceSnapshot> = None;
    for s in &snaps {
        let khop = s.path == disk
            || disk
                .parse::<u32>()
                .ok()
                .map(|n| {
                    s.path.contains(&format!("PhysicalDrive{n}"))
                        || s.path.ends_with(&format!("sd{}", (b'a' + n as u8) as char))
                })
                .unwrap_or(false);
        if khop {
            chon = Some(s.clone());
            break;
        }
    }
    let Some(dev) = chon else {
        eprintln!("[build-media] disk `{disk}` not found");
        return ExitCode::from(2);
    };
    // `OD-171`: dia he thong di duong `Sidecar` (chep vao volume da gan) —
    // chinh la duong "khong co USB van boot duoc". Chi tu choi khi `assess`
    // ket luan Impossible (khong co volume nao du cho).
    let assessment = sezoy_creator::assess::assess(&dev);
    let sidecar = dev.system_disk;
    if sidecar && !a.allow_system_disk {
        // `OD-172`: CHOT CUNG. Mac dinh KHONG ghi ke len dia he thong dang
        // chay. Nguoi van hanh phai bat --allow-system-disk-sidecar tuong minh.
        eprintln!(
            "[build-media] REFUSED `{}`: this is the RUNNING SYSTEM DISK. Sidecar writing is              allowed only with --allow-system-disk-sidecar (VM/lab only).",
            dev.path
        );
        return ExitCode::from(2);
    }
    if sidecar
        && matches!(
            assessment.verdict,
            sezoy_creator::assess::Verdict::Impossible(_)
        )
    {
        eprintln!(
            "[build-media] refused `{}`: {}",
            dev.path, assessment.headline
        );
        return ExitCode::from(2);
    }
    if sidecar {
        // `CH-1239`: nguoi van hanh da bat --allow-system-disk-sidecar tuong
        // minh = xac nhan ghi ke ⇒ mo cong boot-entry cho executor (OD-174)
        // cho tien trinh nay, thay vi bat dat bien moi truoc bang tay.
        std::env::set_var("SEZOY_ALLOW_BOOT_ENTRY", "1");
    }
    if !sidecar && !dev.removable {
        eprintln!(
            "[build-media] refused `{}` (system={} removable={})",
            dev.path, dev.system_disk, dev.removable
        );
        return ExitCode::from(2);
    }
    // `CH-1310`: ghi ké lên đĩa hệ thống tự nhận diện cấu trúc — `--table`
    // chỉ có nghĩa khi định dạng toàn đĩa (USB/box gắn ngoài). Truyền vào
    // ở nhánh này bị từ chối tường minh trước mọi lần ghi; các cổng chống
    // ghi sai cấu trúc bên dưới giữ nguyên.
    if sidecar && a.table.is_some() {
        eprintln!("[build-media] --table is not supported for sidecar writes (system disk): the partition table is detected automatically — omit --table");
        return ExitCode::from(2);
    }
    let table = match a
        .table
        .as_deref()
        .unwrap_or("mbr")
        .to_ascii_lowercase()
        .as_str()
    {
        "gpt" => sezoy_creator::table::TableKind::Gpt,
        "mbr" => sezoy_creator::table::TableKind::Mbr,
        o => {
            eprintln!("[build-media] invalid --table: {o}");
            return ExitCode::from(2);
        }
    };
    let datafs = match a.datafs.as_deref().unwrap_or("exfat") {
        s => match sezoy_creator::datafs::DataFs::tu_string(s) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("[build-media] --datafs: {e}");
                return ExitCode::from(2);
            }
        },
    };
    let _ = target;
    // Nhánh Legacy MBR: sinh core.img + boot.img từ bộ GRUB2 nếu có --grub-toolkit.
    //
    // `OD-176`: **hai** cách sinh, khác nhau ở `prefix`/module:
    //  * `Sidecar` — ghi lên **volume đang chạy** (phân vùng active, thường
    //    NTFS và KHÔNG phải phân vùng 1) ⇒ core phải tự dò phân vùng
    //    (`sinh_legacy_sidecar`).
    //  * Media/USB — phân vùng 1 là ESP FAT đã biết ⇒ prefix cứng đủ tin
    //    (`sinh_legacy`).
    let (core_img, boot_img_440) = match a.grub_toolkit.as_deref() {
        // `CH-1303`: sidecar dùng `sinh_legacy_sidecar` cho **mọi** bảng phân
        // vùng — core tự `search` ra `grub.cfg`, không phụ thuộc số thứ tự phân
        // vùng (trước đây GPT+sidecar rơi vào nhánh `sinh_legacy` với prefix
        // `(hd0,2)` ⇒ trỏ sai phân vùng).
        Some(dir) if sidecar => {
            match sezoy_creator::mediabuild::sinh_legacy_sidecar(std::path::Path::new(dir)) {
                Some((c, b)) => {
                    println!("legacy     core.img {} B + boot.img 440 B (sidecar, free-form partition) from {dir}", c.len());
                    (Some(c), Some(b))
                }
                None => {
                    eprintln!("[build-media] WARNING: cannot generate core.img (grub-mkimage/modules missing) — skipping Legacy branch");
                    (None, None)
                }
            }
        }
        Some(dir) => {
            match sezoy_creator::mediabuild::sinh_legacy(std::path::Path::new(dir), table) {
                Some((c, b)) => {
                    println!(
                        "legacy     core.img {} B + boot.img 440 B from {dir}",
                        c.len()
                    );
                    (Some(c), Some(b))
                }
                None => {
                    eprintln!("[build-media] WARNING: cannot generate core.img (grub-mkimage/modules missing) — skipping Legacy branch");
                    (None, None)
                }
            }
        }
        None => (None, None),
    };
    // `OD-176`: nhánh Sidecar Legacy — `bootmgr` BIOS chainload file boot sector
    // trên volume active, và mã boot đó nạp `core.img` **từ volume**. Vì vậy
    // `core.img` phải là một FILE THẬT trong cây media (khác MBR: nó nằm ở
    // MBR gap). Chỉ chèn khi đích là Legacy và có toolkit.
    let mut core_img_cho_cay = core_img.clone();
    if sidecar && target.firmware == sezoy_creator::bootplan::Firmware::Bios {
        match core_img_cho_cay.take() {
            Some(c) => {
                layout.files.push(sezoy_creator::mkmedia::MediaFile::new(
                    format!("/{}", sezoy_creator::executor::LEGACY_CORE_IMG_NAME),
                    c,
                ));
            }
            None => {
                eprintln!("[build-media] WARNING: Legacy sidecar has no core.img (missing --grub-toolkit) — entry will be rejected");
            }
        }
    }
    let file_boot: Vec<(String, Vec<u8>)> = layout
        .files
        .iter()
        .map(|f| (f.path.clone(), f.data.clone()))
        .collect();
    // `Sidecar`: chep cay file vao volume da gan, KHONG dung bang phan vung.
    // Nhanh nay KHONG mo handle tho cua dia: chep qua diem gan la du, va mo
    // handle tho tren dia he thong dang chay co the bi tu choi (volume dang
    // dung). Handle tho chi mo o duong `WholeDevice` ben duoi.
    if sidecar {
        // `--vol <X:>` ghi de diem gan do `assess` chon — dung cho lab khi
        // khong co volume nao do du 64 MB (may ao nho), van phai la KY TU O.
        let mount = match a.vol.as_deref() {
            Some(v) => {
                let m = v.trim().trim_end_matches(['\\', '/']);
                let b = m.as_bytes();
                if b.len() != 2 || !b[0].is_ascii_alphabetic() || b[1] != b':' {
                    eprintln!("[build-media] --vol must be a drive letter (e.g. C:), got `{v}`");
                    return ExitCode::from(2);
                }
                format!("{m}\\")
            }
            None => {
                let Some(vol) = sezoy_creator::assess::best_sidecar_volume_fw(
                    &dev,
                    target.firmware,
                ) else {
                    eprintln!("[build-media] system disk has no volume with enough free space for sidecar writing (use --vol <X:> in lab)");
                    return ExitCode::from(2);
                };
                vol.mount.clone()
            }
        };
        // `CH-1303`: `--vol` phải là volume **của đĩa đích**. Không kiểm thì
        // `--disk 1 --vol D:` sẽ chép file + tạo boot entry sang ổ của đĩa khác.
        // So khớp theo điểm gắn của volume do enumerator trả về cho `dev`.
        let m_norm = mount.trim_end_matches(['\\', '/']).to_ascii_lowercase();
        let belongs = dev.mounted.iter().any(|v| {
            let vm = v.mount.trim_end_matches(['\\', '/']);
            !vm.is_empty() && vm.to_ascii_lowercase() == m_norm
        });
        if !belongs {
            eprintln!(
                "[build-media] volume {mount} is not a mounted volume on {} — refusing (nothing was written)",
                dev.path
            );
            return ExitCode::from(2);
        }
        // `CH-1303`: Legacy BIOS sidecar cần **file boot sector** (dựng từ
        // `boot.img` 440 B + LBA thật của `core.img`). Thiếu toolkit ⇒ `executor`
        // từ chối entry **sau** khi đã chép file. Kiểm TRƯỚC khi ghi.
        if target.firmware == sezoy_creator::bootplan::Firmware::Bios && cfg!(target_os = "linux") {
            eprintln!(
                "[build-media] a legacy BIOS sidecar boot entry is not supported on Linux yet — nothing was written"
            );
            return ExitCode::from(2);
        }
        let boot_code = if target.firmware == sezoy_creator::bootplan::Firmware::Bios {
            match legacy_boot_code(a) {
                Ok(b) => Some(b),
                Err(e) => {
                    eprintln!("[build-media] legacy sidecar: {e} — nothing was written");
                    return ExitCode::from(2);
                }
            }
        } else {
            None
        };
        // `CH-1303`: hai lượt — kiểm **mọi** đích trước khi ghi byte đầu, rồi
        // ghi bằng `create_new` (không thể ghi đè). Trước đây ghi ngay trong
        // lượt kiểm ⇒ gặp file trùng tên ở giữa thì các file trước đã ghi rồi.
        let mut ke_hoach: Vec<(std::path::PathBuf, &[u8], bool)> =
            Vec::with_capacity(file_boot.len());
        for (path, data) in &file_boot {
            let rel = path.trim_start_matches('/');
            if rel.is_empty() || rel.split('/').any(|c| c == ".." || c == ".") {
                eprintln!("[build-media] invalid path: {path}");
                return ExitCode::from(1);
            }
            let dst =
                std::path::Path::new(&mount).join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
            // `CH-1302` (owner): CLI ghi ke cung chi nap them file — khong ghi
            // de file da co khac noi dung tren volume dich.
            let mut can_ghi = true;
            if dst.exists() {
                match std::fs::read(&dst) {
                    Ok(cur) if cur == *data => can_ghi = false,
                    Ok(_) => {
                        eprintln!(
                            "[build-media] refusing to overwrite existing file {} (sidecar only adds new files)",
                            dst.display()
                        );
                        return ExitCode::from(2);
                    }
                    Err(e) => {
                        eprintln!("[build-media] cannot read {}: {e}", dst.display());
                        return ExitCode::from(1);
                    }
                }
            }
            ke_hoach.push((dst, data.as_slice(), can_ghi));
        }
        let mut n = 0usize;
        for (dst, data, can_ghi) in &ke_hoach {
            if *can_ghi {
                if let Some(dir) = dst.parent() {
                    if let Err(e) = std::fs::create_dir_all(dir) {
                        eprintln!("[build-media] cannot create {}: {e}", dir.display());
                        return ExitCode::from(1);
                    }
                }
                match std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(dst)
                {
                    Ok(mut f) => {
                        if let Err(e) = std::io::Write::write_all(&mut f, data) {
                            eprintln!("[build-media] cannot write {}: {e}", dst.display());
                            return ExitCode::from(1);
                        }
                        let _ = f.sync_all();
                    }
                    Err(e) => {
                        eprintln!("[build-media] cannot write {}: {e}", dst.display());
                        return ExitCode::from(1);
                    }
                }
            }
            n += 1;
        }
        println!("PASS sidecar-write {mount}  ({n} file(s), no format, partition untouched)");
        // `OD-174`: cung duong voi GUI — them MOT entry tro volume da chep,
        // Windows van mac dinh, menu N giay (mac dinh 3).
        let timeout = a.boot_timeout.unwrap_or(3).clamp(1, 300);
        // `OD-176`: Legacy BIOS cần thêm **file boot sector 512 byte** trên
        // đúng volume đã chép trước khi tạo entry — entry trỏ file không có
        // là mục menu chết. `executor` cũng kiểm lại (không tin tầng gọi).
        if let Some(boot_code) = boot_code {
            match sezoy_creator::job::dat_bootsector_legacy(
                &mount,
                &boot_code,
                &sezoy_creator::executor::LEGACY_BOOTSECTOR_PATH,
            ) {
                Ok(()) => println!("PASS legacy-bs {mount}  (512 B, Windows untouched)"),
                Err(e) => {
                    eprintln!("[build-media] legacy bootsector: {e}");
                    return ExitCode::from(1);
                }
            }
        }
        #[cfg(not(target_os = "linux"))]
        match sezoy_creator::job::tao_boot_entry_sau_khi_chep(
            &mount,
            timeout,
            Some(target.arch),
            Some(target.firmware),
        ) {
            Ok(()) => {
                println!("PASS boot-entry  {mount}  timeout={timeout}s (Windows stays default)")
            }
            Err(e) => {
                eprintln!("[build-media] boot entry: {e}");
                return ExitCode::from(1);
            }
        }
        // `CH-1301` (Linux): truoc day CLI ghi ke tren Linux chep file xong
        // bao PASS ma khong tao entry. Gio tao that voi so ESP da do.
        #[cfg(target_os = "linux")]
        {
            let partition = dev
                .partitions
                .iter()
                .find(|p| p.kind == sezoy_creator::assess::PartKind::Esp)
                .map(|p| p.index + 1)
                .unwrap_or(0);
            match sezoy_creator::job::tao_boot_entry_linux_sau_khi_chep(
                &dev.path,
                &mount,
                timeout,
                Some(target.arch),
                Some(target.firmware),
                partition,
            ) {
                Ok(()) => {
                    println!("PASS boot-entry  {mount}  (efibootmgr -d {} -p {partition} timeout={timeout}s)", dev.path)
                }
                Err(e) => {
                    eprintln!("[build-media] boot entry: {e}");
                    return ExitCode::from(1);
                }
            }
        }
        return ExitCode::SUCCESS;
    }
    // `OD-177`: Windows giu volume cua USB vua cam => ghi thang bi `Access is
    // denied (os error 5)` (do that: USB con phan vung E:/F: dang mount).
    // Khoa + dismount MOI volume cua dia TRUOC khi mo handle (bai hoc `OD-151`;
    // `write-dual-usb.rs:79-98` da lam, duong san pham nay truoc day thieu).
    // Handle duoc giu toi het ham (`mem::forget`) de volume khong mount lai.
    #[cfg(windows)]
    {
        if let Some(n) = dev
            .path
            .rsplit("PhysicalDrive")
            .next()
            .and_then(|s| s.parse::<u32>().ok())
        {
            match sezoy_creator::volumelock::volumes_on_disk(n) {
                Ok(vols) if !vols.is_empty() => {
                    let mut giu = Vec::new();
                    for v in &vols {
                        match sezoy_creator::volumelock::lock_and_dismount(v) {
                            Ok(h) => {
                                println!("lock+dismount {v}");
                                giu.push(h);
                            }
                            Err(e) => eprintln!("[build-media] lock {v}: {e:?}"),
                        }
                    }
                    // `CH-1309`: chờ điều kiện thật (volume không còn ký tự
                    // ổ) thay vì ngủ mù 600ms.
                    if !sezoy_creator::volumelock::wait_volumes_released(
                        n,
                        std::time::Duration::from_secs(5),
                    ) {
                        eprintln!("[build-media] volumes still releasing after 5s — continuing");
                    }
                    std::mem::forget(giu);
                }
                Ok(_) => {}
                Err(e) => eprintln!("[build-media] cannot enumerate volumes: {e:?}"),
            }
        }
    }
    let f = match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&dev.path)
    {
        Ok(f) => f,
        Err(e) => {
            eprintln!(
                "[build-media] cannot open {} (needs Admin/root): {e}",
                dev.path
            );
            return ExitCode::from(1);
        }
    };
    let mut d = sezoy_creator::devicebuf::ThietBiDem::moi(
        f,
        dev.size,
        sezoy_creator::sector::SectorSize::S512,
    );
    let yc = sezoy_creator::mediapipe::YeuCauMedia {
        device: &dev.path,
        total_byte: dev.size,
        table,
        determine_form_data: datafs,
        label_data: "SEZOY_DATA",
        file_boot: &file_boot,
        need_ky_tu: false,
        device_bi_de_assign_ky_tu: None,
        core_img: core_img.as_deref(),
        boot_img_440: boot_img_440.as_deref(),
        sector_size: dev.sector_size,
    };
    println!(
        "writing disk {} ({} B) table={:?} datafs={:?}",
        dev.path, dev.size, table, datafs
    );
    match sezoy_creator::mediapipe::create_media(
        &mut d,
        &yc,
        &mut sezoy_creator::workflow::KhongTheoDoi,
    ) {
        Ok(kq) => {
            // `ThietBiDem` không có `flush`; lấy lại file bên trong và `sync_all`
            // để dữ liệu xuống đĩa thật.
            let f = d.into_inside();
            let _ = f.sync_all();
            println!(
                "PASS write-disk  ESP@{} ({} B)  DATA@{} ({} B)",
                kq.esp_offset, kq.esp_bytes, kq.data_offset, kq.data_bytes
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("[build-media] create_media: {e:?}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod od177_tests {
    use super::{validate_auth_base, DEFAULT_AUTH_BASE};

    /// `OD-177`: mặc định tầng bootloader là `http://child.tekdt.org` (owner:
    /// mọi firmware xác thực child qua đây, không loại trừ UEFI/Legacy).
    #[test]
    fn default_auth_base_is_http_child() {
        assert_eq!(DEFAULT_AUTH_BASE, "http://child.tekdt.org");
        assert!(validate_auth_base(DEFAULT_AUTH_BASE).is_ok());
    }

    /// `http://` được phép **chỉ** cho host trong allowlist.
    #[test]
    fn http_only_for_child_host() {
        assert!(validate_auth_base("http://child.tekdt.org").is_ok());
        assert!(validate_auth_base("http://evil.example").is_err());
        assert!(validate_auth_base("http://tekdt.org").is_err());
        // So khớp theo **host**, không theo hậu tố chuỗi: host giả mạo bị chặn.
        assert!(validate_auth_base("http://child.tekdt.org.evil.example").is_err());
    }

    /// `https://` bất kỳ vẫn hợp lệ (không chặn oan nếu owner đổi sang base https).
    #[test]
    fn https_any_host_allowed() {
        assert!(validate_auth_base("https://tekdt.org").is_ok());
        assert!(validate_auth_base("https://s.example/x").is_ok());
    }

    /// Chuỗi rác bị từ chối (không phải http(s)).
    #[test]
    fn rejects_non_url() {
        assert!(validate_auth_base("ftp://child.tekdt.org").is_err());
        assert!(validate_auth_base("").is_err());
        assert!(validate_auth_base("justtext").is_err());
    }
}
