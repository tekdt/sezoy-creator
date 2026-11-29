//! `device-grant` — chay THAT luong dang ky thiet bi RFC 8628 roi ghi
//! `sezoy-client.json` (OD-134/OD-146, ke hoach §8.2).
//!
//! Lenh:
//! ```text
//! cargo run --example device-grant -- \
//!   --base-url https://tekdt.org \
//!   --label "may-ky-thuat-01" \
//!   --resource-id iso_abc123 \
//!   --local-bind 127.0.0.1:13260 \
//!   --out-dir X:\Tools
//! ```
//!
//! In ra `user_code` + `verification_uri` de nguoi dung duyet tren trinh duyet,
//! poll toi khi duoc duyet, doi lay `child_token`, roi ghi config.
//! **KHONG** in token (OD-031 / rule 7).

use std::path::PathBuf;
use std::process::ExitCode;
use std::thread::sleep;
use std::time::Duration;

use sezoy_creator::saas::{self, ClientConfig, CurlTransport, GrantOptions, WINDOWS_MODE};

struct Args {
    base_url: String,
    label: String,
    resource_id: String,
    saas_url: String,
    connector: String,
    mode: String,
    local_bind: String,
    out_dir: PathBuf,
}

fn usage() -> ExitCode {
    eprintln!("device-grant --base-url <url> --resource-id <id> --out-dir <dir>");
    eprintln!("  [--label <nhan>] [--mode iscsi|nbd] [--local-bind 127.0.0.1:PORT]");
    eprintln!("  [--saas-url <endpoint ticket>] [--connector <host:port>]");
    ExitCode::from(2)
}

fn parse_args() -> Result<Args, ExitCode> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let mut base_url = None;
    let mut label = "sezoy-creator".to_string();
    let mut resource_id = None;
    let mut saas_url = None;
    let mut connector = "connector-01.tekdt.org:443".to_string();
    let mut mode = WINDOWS_MODE.to_string();
    let mut local_bind = "127.0.0.1:13260".to_string();
    let mut out_dir = None;

    let mut i = 0;
    while i < a.len() {
        let need = |i: usize| -> Result<&str, ExitCode> {
            a.get(i + 1).map(String::as_str).ok_or_else(|| {
                eprintln!("tham so {} thieu gia tri", a[i]);
                ExitCode::from(2)
            })
        };
        match a[i].as_str() {
            "--base-url" => {
                base_url = Some(need(i)?.to_string());
                i += 2;
            }
            "--label" => {
                label = need(i)?.to_string();
                i += 2;
            }
            "--resource-id" => {
                resource_id = Some(need(i)?.to_string());
                i += 2;
            }
            "--saas-url" => {
                saas_url = Some(need(i)?.to_string());
                i += 2;
            }
            "--connector" => {
                connector = need(i)?.to_string();
                i += 2;
            }
            "--mode" => {
                mode = need(i)?.to_string();
                i += 2;
            }
            "--local-bind" => {
                local_bind = need(i)?.to_string();
                i += 2;
            }
            "--out-dir" => {
                out_dir = Some(PathBuf::from(need(i)?));
                i += 2;
            }
            "-h" | "--help" => return Err(usage()),
            other => {
                eprintln!("tham so la: {other}");
                return Err(usage());
            }
        }
    }

    let Some(base_url) = base_url else {
        eprintln!("thieu --base-url");
        return Err(usage());
    };
    let Some(resource_id) = resource_id else {
        eprintln!("thieu --resource-id");
        return Err(usage());
    };
    let Some(out_dir) = out_dir else {
        eprintln!("thieu --out-dir");
        return Err(usage());
    };
    let saas_url = saas_url.unwrap_or_else(|| saas::endpoint(&base_url, "/api/v1/auth/ticket"));
    Ok(Args {
        base_url,
        label,
        resource_id,
        saas_url,
        connector,
        mode,
        local_bind,
        out_dir,
    })
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(code) => return code,
    };

    let mut transport = CurlTransport::default();
    let opts = GrantOptions {
        base_url: args.base_url.clone(),
        client_label: args.label.clone(),
        max_wait_sec: 600,
    };

    eprintln!("[device-grant] xin ma tren {} ...", args.base_url);
    let parent = match saas::run_device_grant(
        &mut transport,
        &opts,
        |sec| sleep(Duration::from_secs(sec)),
        |auth| {
            println!();
            println!("  Mo trinh duyet: {}", auth.verification_uri);
            println!("  Nhap ma:        {}", auth.user_code);
            if !auth.verification_uri_complete.is_empty() {
                println!("  Hoac mo:        {}", auth.verification_uri_complete);
            }
            println!("  (het han sau {} giay)", auth.expires_in);
            println!();
        },
    ) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("[device-grant] that bai: {e}");
            return ExitCode::from(1);
        }
    };

    let child = match saas::issue_child_token(&mut transport, &args.base_url, &parent, &args.label)
    {
        Ok(t) => t,
        Err(e) => {
            eprintln!("[device-grant] cap child_token that bai: {e}");
            return ExitCode::from(1);
        }
    };

    // `/child-token` giờ trả kèm `quota` (`OD-014`) — chỉ để hiển thị.
    if let Some(q) = child.quota {
        println!(
            "[device-grant] quota: {}/{} (con {})",
            q.used, q.limit, q.remaining
        );
    }

    let cfg = ClientConfig {
        saas_url: args.saas_url,
        bootstrap_token: child.token,
        default_connector: args.connector,
        mode: args.mode,
        resource_id: args.resource_id,
        local_bind: args.local_bind,
        connect_timeout_sec: 10,
        tls_min_version: "1.2".to_string(),
        log_level: "info".to_string(),
        ready_dir: String::new(),
    };

    match saas::write_client_config(&args.out_dir, &cfg) {
        Ok(path) => {
            println!("[device-grant] da ghi {}", path.display());
            let ready = saas::ready_marker_path(&path, &cfg.ready_dir);
            println!(
                "[device-grant] connector se ghi marker sau khi bind: {}",
                ready.display()
            );
            println!("[device-grant] bootstrap_token KHONG in ra (OD-031).");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("[device-grant] ghi config that bai: {e}");
            ExitCode::from(1)
        }
    }
}
