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
//!
//! **Khong bao gio** ghi private key / token ra stdout/log; chi ghi theo duong
//! nguoi dung chi dinh. Mat khau doc tu file/stdin, **khong** qua argv.

use sezoy_creator::auth::{AuthEngine, ClientSpec, SaasBackend};
use sezoy_creator::httpview::HttpView;
use sezoy_creator::saas::{CurlTransport, Secret, WriteError};
use std::process::ExitCode;

fn usage() {
    eprintln!("sezoy-creator <lenh>");
    eprintln!();
    eprintln!("  mok-gen --out-dir <dir>    sinh private.pem + mok.cer + mok.esl");
    eprintln!("  mok-check <file.cer>       kiem `.cer` va in fingerprint");
    eprintln!();
    eprintln!("  auth-device --base-url <url> --label <ten> --out-dir <dir> \\");
    eprintln!("              --resource-id <id> [--mode iscsi|nbd] [--local-bind ip:port]");
    eprintln!("  auth-login  --base-url <url> --account <acc> --label <ten> \\");
    eprintln!("              --out-dir <dir> --resource-id <id> \\");
    eprintln!("              --password-file <path> | --password-stdin");
    eprintln!();
    eprintln!("  serve       --base-url <url> --label <ten> --out-dir <dir> \\");
    eprintln!("              --resource-id <id> [--bind 127.0.0.1:8765] \\");
    eprintln!("              [--devices-json <snapshots.json>]");
    eprintln!("              (HTTP view noi bo, chi loopback, OD-014;");
    eprintln!("               tu dong resume sezoy-client.json trong --out-dir)");
    eprintln!();
    eprintln!("Dung xuyen suot du an cho ISO khong ho tro Secure Boot (OD-110).");
}

fn main() -> ExitCode {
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
        "help" | "--help" | "-h" => {
            usage();
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("lenh la: {other}");
            usage();
            ExitCode::from(2)
        }
    }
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
                eprintln!("tham so la: {other}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(dir) = out_dir else {
        eprintln!("thieu --out-dir");
        return ExitCode::from(2);
    };
    let kp = match sezoy_creator::mok::MokKeypair::generate(&cn) {
        Ok(k) => k,
        Err(e) => {
            eprintln!("[mok-gen] that bai: {e}");
            return ExitCode::from(1);
        }
    };
    // Tao thu muc neu chua co.
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("[mok-gen] khong tao duoc thu muc {dir}: {e}");
        return ExitCode::from(1);
    }
    let p_priv = format!("{dir}/private_key.pem");
    let p_cer = format!("{dir}/mok.cer");
    let p_esl = format!("{dir}/mok.esl");
    // Ghi private key TRUOC, va neu that bai thi KHONG ghi cert (tranh trang thai
    // nua voi: co cert ma mat khoa).
    if let Err(e) = std::fs::write(&p_priv, kp.private_pem.as_bytes()) {
        eprintln!("[mok-gen] khong ghi duoc private key: {e}");
        return ExitCode::from(1);
    }
    if let Err(e) = std::fs::write(&p_cer, kp.cer_bytes()) {
        eprintln!("[mok-gen] khong ghi duoc {p_cer}: {e}");
        return ExitCode::from(1);
    }
    let esl = kp.esl();
    if let Err(e) = std::fs::write(&p_esl, &esl) {
        eprintln!("[mok-gen] khong ghi duoc {p_esl}: {e}");
        return ExitCode::from(1);
    }
    // Chi in TEN FILE + fingerprint. KHONG in private key, khong in PEM.
    println!("da sinh:");
    println!("  {p_priv}   <- KHOA RIENG: giu ky, KHONG commit, KHONG gui ai");
    println!(
        "  {p_cer}    {} byte  <- dua vao MokManager de enroll",
        kp.cer_bytes().len()
    );
    println!(
        "  {p_esl}    {} byte  <- duong ghi bien UEFI MokList",
        esl.len()
    );
    println!();
    println!("CN = {cn}");
    println!("fingerprint (SHA-256 DER) = {}", kp.fingerprint);
    println!();
    println!("=> Doi chieu fingerprint tren voi kenh chinh thuc cua owner TRUOC khi enroll.");
    ExitCode::SUCCESS
}

/// `mok-check <file>` — doc `.cer` (DER tran hoac ESL) va in fingerprint.
fn cmd_mok_check(args: &[String]) -> ExitCode {
    let Some(path) = args.first() else {
        eprintln!("thieu duong dan file");
        return ExitCode::from(2);
    };
    let raw = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("khong doc duoc {path}: {e}");
            return ExitCode::from(2);
        }
    };
    // Thu doc dang EFI_SIGNATURE_LIST truoc (co header 28 byte + GUID X509);
    // neu khong duoc thi coi la DER tran.
    match sezoy_creator::mok::parse_efi_signature_list(&raw) {
        Ok(certs) => {
            println!("dang: EFI_SIGNATURE_LIST, {} cert", certs.len());
            for (n, c) in certs.iter().enumerate() {
                println!(
                    "  [{n}] {} byte  sha256={}",
                    c.len(),
                    sezoy_creator::mok::fingerprint(c)
                );
            }
        }
        Err(_) => {
            println!("dang: DER X.509 tran (khong phai ESL)");
            println!(
                "  {} byte  sha256={}",
                raw.len(),
                sezoy_creator::mok::fingerprint(&raw)
            );
            println!();
            println!(
                "=> Doi chieu fingerprint nay voi kenh chinh thuc cua owner TRUOC khi enroll."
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
    password_file: Option<String>,
    password_stdin: bool,
    /// Địa chỉ bind cho `serve` (mặc định `127.0.0.1:8765`).
    bind: Option<String>,
    /// File JSON `Vec<DeviceSnapshot>` cho `serve` (`OD-133`). Chỉ dùng để chạy
    /// thử/lab: nguồn thiết bị thật là đơn vị riêng. Thiếu ⇒ danh sách rỗng.
    devices_json: Option<String>,
    spec: ClientSpec,
}

fn next_val<'a>(args: &'a [String], i: usize, key: &str) -> Result<&'a str, String> {
    args.get(i + 1)
        .map(|s| s.as_str())
        .ok_or_else(|| format!("thieu gia tri cho {key}"))
}

fn parse_auth_args(args: &[String]) -> Result<AuthArgs, String> {
    let mut base_url = None;
    let mut label = None;
    let mut out_dir = None;
    let mut account = None;
    let mut password_file = None;
    let mut password_stdin = false;
    let mut bind = None;
    let mut devices_json = None;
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
            "--local-bind" => {
                spec.local_bind = next_val(args, i, key)?.to_string();
                i += 2;
            }
            "--connect-timeout" => {
                spec.connect_timeout_sec = next_val(args, i, key)?
                    .parse()
                    .map_err(|_| "connect-timeout khong phai so".to_string())?;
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
            other => return Err(format!("tham so la: {other}")),
        }
    }
    Ok(AuthArgs {
        base_url: base_url.ok_or("thieu --base-url")?,
        label: label.ok_or("thieu --label")?,
        out_dir: out_dir.ok_or("thieu --out-dir")?,
        account,
        password_file,
        password_stdin,
        bind,
        devices_json,
        spec,
    })
}

/// Đọc mật khẩu từ `--password-file` hoặc stdin; **không** nhận qua argv.
fn read_password(file: Option<&str>, stdin: bool) -> Result<String, String> {
    let raw = match (file, stdin) {
        (Some(p), _) => {
            std::fs::read_to_string(p).map_err(|e| format!("khong doc duoc {p}: {e}"))?
        }
        (None, true) => {
            use std::io::Read as _;
            let mut s = String::new();
            std::io::stdin()
                .read_to_string(&mut s)
                .map_err(|e| format!("doc stdin loi: {e}"))?;
            s
        }
        (None, false) => return Err("thieu --password-file hoac --password-stdin".to_string()),
    };
    let pw = raw.trim_end_matches(|c| c == '\r' || c == '\n').to_string();
    if pw.is_empty() {
        return Err("mat khau rong".to_string());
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
                eprintln!("[auth-login] thieu --account");
                return ExitCode::from(2);
            }
            Some(acc) if acc.trim().is_empty() => {
                eprintln!("[auth-login] --account rong");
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
            println!("Mo trinh duyet: {}", auth.verification_uri);
            println!("Nhap ma: {}", auth.user_code);
            if !auth.verification_uri_complete.is_empty() {
                println!("Hoac mo: {}", auth.verification_uri_complete);
            }
            println!("Dang cho duyet (toi da 900s)...");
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
            if let Err(e) = eng.login_with_password(acc, &pw) {
                eprintln!("[auth-login] {e}");
                return ExitCode::from(1);
            }
        }
    }

    if let Err(e) = eng.exchange_child_token(&a.label) {
        eprintln!("[auth] doi child_token that bai: {e}");
        return ExitCode::from(1);
    }
    // `OD-014`: CLI hiển thị cùng số liệu quota với view HTTP (SaaS quyết định,
    // creator chỉ hiển thị).
    if let Some(q) = eng.quota() {
        println!("han muc: {}/{} (con {})", q.used, q.limit, q.remaining);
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
    println!("da ghi cau hinh: {}", path.display());
    println!("connector se ghi bao san sang: {}", ready.display());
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
    match sezoy_creator::saas::read_client_config(&out_dir) {
        Ok((path, cfg)) => {
            if let Err(e) = eng.resume_config(path.clone(), &cfg) {
                eprintln!("[serve] {e}");
                return ExitCode::from(1);
            }
            println!("[serve] resume {} (configured)", path.display());
        }
        Err(WriteError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            eprintln!("[serve] {e}");
            return ExitCode::from(1);
        }
    }
    let mut view = HttpView::new(eng, a.spec.clone(), out_dir);
    if let Some(p) = a.devices_json.as_ref() {
        view = view.with_device_source(Box::new(sezoy_creator::devicesrc::JsonFileSource {
            path: std::path::PathBuf::from(p),
        }));
    }
    // Kiểm loopback TRƯỚC khi in URL để không in địa chỉ sẽ bị từ chối.
    match bind.parse::<std::net::SocketAddr>() {
        Ok(addr) if addr.ip().is_loopback() => {}
        Ok(_) => {
            eprintln!("[serve] chi bind 127.0.0.1");
            return ExitCode::from(1);
        }
        Err(_) => {
            eprintln!("[serve] bind khong hop le: {bind}");
            return ExitCode::from(1);
        }
    }
    println!("HTTP view: http://{bind}/  (chi loopback; Ctrl+C de dung)");
    match sezoy_creator::httpview::serve(&bind, &mut view) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("[serve] {e}");
            ExitCode::from(1)
        }
    }
}
