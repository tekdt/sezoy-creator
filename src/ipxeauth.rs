//! `ipxeauth.rs` — sinh script iPXE **xác thực SaaS rồi chuyển sang SEZOY binary**.
//!
//! ## Kiến trúc hai pha (owner, `OD-124`)
//!
//! > SaaS **chỉ xác thực**, KHÔNG phục vụ boot. Sau khi xác thực, SaaS trả về
//! > **kết nối trực tiếp tới SEZOY binary**; lúc đó mới chạy script iPXE để nhận
//! > **script phase 1** của SEZOY binary (script chứa menu ISO) — **giống hệt
//! > trong LAN**.
//!
//! ```text
//!  PHA 1  iPXE ──chain──▶ SaaS  /auth/<child_token>
//!                          │
//!                          │  SaaS: xác thực child token
//!                          │        + chọn SEZOY binary (policy)
//!                          ▼
//!                       200/302 với URL  http://<sezoy-host>/sezoy/phase1.ipxe
//!                          │
//!  PHA 2  iPXE ──chain──▶ SEZOY binary  /sezoy/phase1.ipxe
//!                          │
//!                          ▼
//!                       script phase 1 (menu ISO) — Y HỆT trong LAN
//! ```
//!
//! Điểm cốt lõi: **script phase 1 do SEZOY binary phục vụ**, không do SaaS. Từ
//! pha 2 trở đi, luồng giống hệt LAN ⇒ không phát sinh định dạng script thứ hai.
//!
//! ## Đã ĐO (không suy đoán)
//!
//! iPXE `chain` tới endpoint SaaS gọi HTTP, nhận **script iPXE** trong thân
//! phản hồi 200 và **thực thi ngay** — đo bằng QEMU + mock (`OD-124`):
//!
//! ```text
//! S1_START
//! http://10.0.2.2:18081/auth/CHILDTOKEN123... ok
//! SAAS_AUTH_OK token=CHILDTOKEN123        <- script do SaaS tra ve da chay
//! ```
//!
//! ## Vì sao KHÔNG nhúng child token vào URL dạng thô ở production
//!
//! Token trong URL sẽ nằm trong log của SaaS/proxy. Ở đây **vẫn** dùng URL vì
//! đó là cách duy nhất iPXE có (không header tuỳ ý ở tầng này — `AGENTS.md` mục 9);
//! nhưng hàm [`render_prefixed_script`] cho phép tách **token công khai** khỏi
//! **secret**, và ghi rõ trong tài liệu. Không tự đổi giao thức khi chưa có
//! quyết định của owner.

/// Cấu hình pha 1 (xác thực SaaS).
#[derive(Debug, Clone)]
pub struct SaasAuth {
    /// Gốc URL của SaaS, KHÔNG có `/` cuối. Ví dụ `https://saas.tekdt.org`.
    pub saas_base: String,
    /// **Token công khai** của người dùng cuối (child token id) — ĐÃ ĐO: nằm
    /// trong URL là **chấp nhận được** vì lớp bảo vệ thật là **UUID bo mạch**
    /// (owner `OD-125`, plan §1696). Token lộ trong log ⇒ kẻ khác **vẫn không
    /// dùng được** trên máy khác khi machine-binding đang BẬT.
    pub child_token_id: String,
    /// Đường dẫn endpoint xác thực trên SaaS. Mặc định [`DEFAULT_AUTH_PATH`].
    pub auth_path: String,
}

/// Đường dẫn xác thực mặc định trên SaaS.
pub const DEFAULT_AUTH_PATH: &str = "/auth";

impl SaasAuth {
    pub fn new(saas_base: impl Into<String>, child_token_id: impl Into<String>) -> Self {
        SaasAuth {
            saas_base: saas_base.into(),
            child_token_id: child_token_id.into(),
            auth_path: DEFAULT_AUTH_PATH.to_string(),
        }
    }

    /// URL đầy đủ mà iPXE sẽ `chain` ở pha 1, **kèm UUID bo mạch** dạng tham số
    /// truy vấn.
    ///
    /// ĐÃ ĐO (`OD-125`): iPXE cung cấp `${uuid}` = UUID bo mạch (SMBIOS, qua
    /// `smbios --type 1`). `SERIAL` **rỗng** trên QEMU ⇒ **không** dùng serial
    /// làm khoá (plan §1696: chỉ dùng UUID bo mạch, vì người dùng thay linh kiện).
    ///
    /// Đặt UUID trong **truy vấn** để SaaS `chain` được (iPXE tầng này không gửi
    /// header tuỳ ý — `AGENTS.md` mục 9). SaaS dùng nó để: lần đầu **gắn**, các
    /// lần sau **kiểm khớp** (`OD-125`, plan §1696).
    pub fn auth_url(&self) -> String {
        format!(
            "{}{}/{}?uuid=${{uuid}}&arch=${{buildarch}}&platform=${{platform}}",
            self.saas_base.trim_end_matches('/'),
            self.auth_path,
            self.child_token_id
        )
    }
}

/// Sinh script iPXE pha 1 — chạy từ media, chỉ làm **một** việc: xác thực với
/// SaaS rồi trao quyền cho script mà SaaS trả về.
///
/// Script này **không** biết gì về SEZOY binary; địa chỉ SEZOY do SaaS quyết
/// định (owner: SaaS chọn kết nối trực tiếp). Nhờ vậy đổi hạ tầng SEZOY không
/// phải ghi lại media.
pub fn render_phase1(auth: &SaasAuth) -> String {
    format!(
        "#!ipxe\n\
         # sezoy-creator: phase 1 - authenticate with SaaS (OD-124).\n\
         # SaaS only authenticates; it returns the URL of the SEZOY binary.\n\
         echo SEZOY: authenticating with SaaS\n\
         dhcp || goto no_dhcp\n\
         chain {url} || goto auth_failed\n\
         goto unexpected\n\
         :no_dhcp\n\
         echo SEZOY: DHCP failed - check network\n\
         sleep 10\n\
         exit\n\
         :auth_failed\n\
         echo SEZOY: SaaS authentication failed - check child token\n\
         sleep 10\n\
         exit\n\
         :unexpected\n\
         echo SEZOY: SaaS returned no script\n\
         sleep 10\n\
         exit\n",
        url = auth.auth_url()
    )
}

/// Sinh **script iPXE mà SaaS phải trả về** ở pha 1 (thân phản hồi 200).
///
/// Đây là hợp đồng giữa SaaS (PHP) và media: SaaS xác thực child token, chọn
/// SEZOY binary theo policy, rồi trả **đúng** script này với
/// `{sezoy_base}` = kết nối trực tiếp tới SEZOY binary.
///
/// `sezoy_base` KHÔNG được là chính SaaS — owner: "không đi qua SaaS" trong
/// giai đoạn boot (`OD-011`).
pub fn render_saas_response(sezoy_base: &str, phase1_path: &str) -> String {
    format!(
        "#!ipxe\n\
         # sezoy-creator: phase 1 response - handed back by SaaS (OD-124).\n\
         # From here on the flow is the SAME as on a LAN: SEZOY binary serves\n\
         # the phase 1 script (ISO menu).\n\
         echo SEZOY: authenticated - contacting SEZOY binary\n\
         chain {sezoy_base}{phase1_path} || goto sezoy_failed\n\
         goto unexpected\n\
         :sezoy_failed\n\
         echo SEZOY: cannot reach SEZOY binary\n\
         sleep 10\n\
         exit\n\
         :unexpected\n\
         echo SEZOY: SEZOY binary returned no script\n\
         sleep 10\n\
         exit\n",
        sezoy_base = sezoy_base.trim_end_matches('/'),
        phase1_path = phase1_path
    )
}

/// Đường dẫn mặc định mà SEZOY binary phục vụ script phase 1 (menu ISO).
pub const DEFAULT_SEZOY_PHASE1_PATH: &str = "/sezoy/phase1.ipxe";

/// Kiểm **hợp đồng** giữa hai pha: script pha 1 phải trỏ tới SaaS, và script
/// SaaS trả về phải trỏ tới **SEZOY**, không phải chính SaaS.
///
/// Trả danh sách vi phạm (rỗng = hợp lệ). Đây là chỗ mã hoá luật owner
/// "SaaS không phục vụ boot (`OD-011`/`OD-124`)".
pub fn check_contract(phase1: &str, saas_response: &str, auth: &SaasAuth) -> Vec<String> {
    let mut v = Vec::new();
    let a = auth.auth_url();
    if !phase1.contains(&a) {
        v.push(format!("phase1 khong tro toi SaaS ({a})"));
    }
    // Pha 1 KHONG duoc tro thang toi SEZOY (bo qua xac thuc).
    if phase1.contains("/sezoy/") {
        v.push("phase1 tro toi SEZOY — BO QUA xac thuc SaaS".to_string());
    }
    // Phan hoi SaaS PHAI tro toi SEZOY.
    if !saas_response.contains("/sezoy/") {
        v.push("phan hoi SaaS khong tro toi SEZOY".to_string());
    }
    // Va KHONG duoc tro lai chinh SaaS (vong lap / SaaS phuc vu boot).
    let saas_host = auth.saas_base.trim_end_matches('/');
    if saas_response.contains(&format!("chain {saas_host}")) {
        v.push("phan hoi SaaS tro lai chinh SaaS — SaaS KHONG phuc vu boot".to_string());
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auth() -> SaasAuth {
        SaasAuth::new("https://saas.tekdt.org", "PUBTOKEN123")
    }

    #[test]
    fn auth_url_is_well_formed() {
        let u = auth().auth_url();
        assert!(
            u.starts_with("https://saas.tekdt.org/auth/PUBTOKEN123?"),
            "{u}"
        );
        assert!(u.contains("uuid=${uuid}"), "phai gui UUID bo mach: {u}");
        // Base co '/' cuoi khong sinh '//'.
        let a = SaasAuth::new("https://saas.tekdt.org/", "T");
        assert!(
            a.auth_url().starts_with("https://saas.tekdt.org/auth/T?"),
            "{}",
            a.auth_url()
        );
    }

    /// OD-125: URL pha 1 phai mang DU thong tin SaaS can de (a) gan/kiem UUID
    /// bo mach, (b) chon SEZOY binary dung arch.
    #[test]
    fn auth_url_carries_uuid_and_arch() {
        let u = auth().auth_url();
        for need in ["uuid=${uuid}", "arch=${buildarch}", "platform=${platform}"] {
            assert!(u.contains(need), "thieu {need} trong {u}");
        }
    }

    /// KHONG duoc dung serial lam khoa — do that tren QEMU cho SERIAL rong, va
    /// plan §1696 noi chi dung UUID bo mach (nguoi dung thay linh kien).
    #[test]
    fn auth_url_does_not_use_serial() {
        let u = auth().auth_url();
        assert!(
            !u.contains("serial"),
            "khong duoc dung serial lam khoa: {u}"
        );
    }

    #[test]
    fn phase1_chains_to_saas_only() {
        let s = render_phase1(&auth());
        assert!(s.starts_with("#!ipxe"));
        assert!(s.contains("chain https://saas.tekdt.org/auth/PUBTOKEN123"));
        assert!(s.contains("dhcp ||"), "phai co DHCP truoc khi chain");
        assert!(!s.contains("/sezoy/"), "pha 1 khong duoc biet ve SEZOY");
    }

    #[test]
    fn phase1_has_error_branches() {
        let s = render_phase1(&auth());
        for label in [":no_dhcp", ":auth_failed", ":unexpected"] {
            assert!(s.contains(label), "thieu nhanh {label}: {s}");
        }
    }

    #[test]
    fn saas_response_chains_to_sezoy() {
        let r = render_saas_response("http://198.51.100.7", DEFAULT_SEZOY_PHASE1_PATH);
        assert!(
            r.contains("chain http://198.51.100.7/sezoy/phase1.ipxe"),
            "{r}"
        );
        assert!(r.contains(":sezoy_failed"));
    }

    #[test]
    fn saas_response_never_points_back_to_saas() {
        let r = render_saas_response("http://198.51.100.7", DEFAULT_SEZOY_PHASE1_PATH);
        assert!(
            !r.contains("saas.tekdt.org"),
            "phan hoi khong duoc tro ve SaaS: {r}"
        );
    }

    #[test]
    fn contract_holds_for_well_formed_pair() {
        let a = auth();
        let p1 = render_phase1(&a);
        let r = render_saas_response("http://198.51.100.7", DEFAULT_SEZOY_PHASE1_PATH);
        assert!(check_contract(&p1, &r, &a).is_empty());
    }

    #[test]
    fn contract_catches_phase1_bypassing_saas() {
        let a = auth();
        // Pha 1 tro thang SEZOY => bo qua xac thuc.
        let bad = "#!ipxe\nchain http://198.51.100.7/sezoy/phase1.ipxe\n";
        let r = render_saas_response("http://198.51.100.7", DEFAULT_SEZOY_PHASE1_PATH);
        let v = check_contract(bad, &r, &a);
        assert!(v.iter().any(|s| s.contains("BO QUA xac thuc")), "{v:?}");
    }

    #[test]
    fn contract_catches_saas_serving_boot() {
        let a = auth();
        let p1 = render_phase1(&a);
        // Phan hoi SaaS tro lai chinh SaaS => SaaS dang phuc vu boot.
        let bad = "#!ipxe\nchain https://saas.tekdt.org/sezoy/phase1.ipxe\n";
        let v = check_contract(&p1, bad, &a);
        assert!(
            v.iter().any(|s| s.contains("KHONG phuc vu boot")),
            "phai bat duoc SaaS phuc vu boot: {v:?}"
        );
    }

    #[test]
    fn contract_catches_missing_sezoy_hop() {
        let a = auth();
        let p1 = render_phase1(&a);
        let bad = "#!ipxe\necho nothing\n";
        let v = check_contract(&p1, bad, &a);
        assert!(v.iter().any(|s| s.contains("khong tro toi SEZOY")), "{v:?}");
    }

    #[test]
    fn all_generated_scripts_are_ascii() {
        let a = auth();
        for s in [
            render_phase1(&a),
            render_saas_response("http://198.51.100.7", DEFAULT_SEZOY_PHASE1_PATH),
        ] {
            for l in s.lines() {
                assert!(l.is_ascii(), "co ky tu ngoai ASCII: {l:?}");
            }
        }
    }
}
