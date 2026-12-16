//! `ipxeauth.rs` — sinh **hai script iPXE** của luồng xác thực hai pha.
//!
//! # Kiến trúc (owner chốt)
//!
//! Dịch vụ xác thực **chỉ xác thực**, KHÔNG phục vụ boot. Sau khi xác thực, nó
//! trả về **kết nối trực tiếp tới SEZOY binary**; từ đó luồng **giống hệt khi
//! chạy trong LAN** — script menu ISO luôn do SEZOY binary phục vụ, không phát
//! sinh định dạng script thứ hai.
//!
//! ```text
//! pha 1   media ──chain──▶ dịch vụ xác thực ──▶ trả URL của SEZOY binary
//! pha 2   media ──chain──▶ SEZOY binary      ──▶ script menu ISO
//! ```
//!
//! Điểm cốt lõi: **script menu do SEZOY binary phục vụ**. Nhờ vậy đổi hạ tầng
//! SEZOY không phải ghi lại media.
//!
//! # Đã ĐO (không suy đoán)
//!
//! iPXE `chain` tới endpoint xác thực gọi HTTP, nhận **script iPXE** trong thân
//! phản hồi 200 và **thực thi ngay** — đo bằng QEMU + mock.
//!
//! # Vì sao token nằm trong URL
//!
//! iPXE ở tầng này **không gửi được header tuỳ ý** (`AGENTS.md` mục 9), nên URL
//! là cách duy nhất. Lớp bảo vệ thật nằm ở **phía dịch vụ xác thực**.
//!
//! # Không có secret trong tệp này
//!
//! Mọi giá trị ở đây là **tham số cấu hình** do tầng trên truyền vào. Không
//! nhúng khoá, mật khẩu hay nội dung cấu hình máy.

/// Cấu hình pha 1 (xác thực).
#[derive(Debug, Clone)]
pub struct SaasAuth {
    /// Gốc URL của dịch vụ xác thực, KHÔNG có `/` cuối.
    pub saas_base: String,
    /// **Định danh công khai** của media (không phải secret).
    ///
    /// Nằm trong URL là **chấp nhận được**: lớp bảo vệ thật nằm ở phía dịch vụ
    /// (ràng buộc theo máy), nên lộ định danh trong log **không** đủ để dùng
    /// trên máy khác.
    pub child_token_id: String,
    /// Đường dẫn endpoint xác thực. Mặc định [`DEFAULT_AUTH_PATH`].
    pub auth_path: String,
}

/// Đường dẫn xác thực mặc định.
pub const DEFAULT_AUTH_PATH: &str = "/auth";

impl SaasAuth {
    pub fn new(saas_base: impl Into<String>, child_token_id: impl Into<String>) -> Self {
        SaasAuth {
            saas_base: saas_base.into(),
            child_token_id: child_token_id.into(),
            auth_path: DEFAULT_AUTH_PATH.to_string(),
        }
    }

    /// URL đầy đủ mà iPXE `chain` ở pha 1, kèm **định danh máy** dạng tham số
    /// truy vấn.
    ///
    /// ĐÃ ĐO: iPXE cung cấp `${uuid}` từ SMBIOS. `SERIAL` **rỗng** trên QEMU
    /// ⇒ **không** dùng serial làm khoá (người dùng thay linh kiện).
    ///
    /// Định danh máy phải nằm trong **truy vấn** vì iPXE tầng này không gửi
    /// header tuỳ ý (`AGENTS.md` mục 9).
    pub fn auth_url(&self) -> String {
        format!(
            "{}{}/{}?uuid=${{uuid}}&arch=${{buildarch}}&platform=${{platform}}",
            self.saas_base.trim_end_matches('/'),
            self.auth_path,
            self.child_token_id
        )
    }
}

/// Sinh script iPXE pha 1 — chạy từ media, chỉ làm **một** việc: xác thực rồi
/// trao quyền cho script mà dịch vụ xác thực trả về.
///
/// Script này **không** biết địa chỉ SEZOY binary; địa chỉ đó do dịch vụ xác
/// thực quyết định. Nhờ vậy đổi hạ tầng SEZOY **không** phải ghi lại media.
pub fn render_phase1(auth: &SaasAuth) -> String {
    format!(
        "#!ipxe\n\
         # sezoy-creator: phase 1 - authenticate, then chain.\n\
         # The auth service only authenticates; it returns the SEZOY URL.\n\
         echo SEZOY: authenticating\n\
         dhcp || goto no_dhcp\n\
         chain {url} || goto auth_failed\n\
         goto unexpected\n\
         :no_dhcp\n\
         echo SEZOY: DHCP failed - check network\n\
         sleep 10\n\
         exit\n\
         :auth_failed\n\
         echo SEZOY: authentication failed - check media token\n\
         sleep 10\n\
         exit\n\
         :unexpected\n\
         echo SEZOY: auth service returned no script\n\
         sleep 10\n\
         exit\n",
        url = auth.auth_url()
    )
}

/// Sinh **script iPXE mà dịch vụ xác thực phải trả về** ở pha 1 (thân phản hồi
/// 200).
///
/// Đây là **hợp đồng** giữa dịch vụ xác thực và media: dịch vụ xác minh định
/// danh, chọn SEZOY binary theo policy, rồi trả **đúng** script này với
/// `{sezoy_base}` = kết nối trực tiếp tới SEZOY binary.
///
/// `sezoy_base` **KHÔNG** được là chính dịch vụ xác thực — luật owner: giai
/// đoạn boot **không** đi qua nó (`OD-011`).
pub fn render_saas_response(sezoy_base: &str, phase1_path: &str) -> String {
    format!(
        "#!ipxe\n\
         # sezoy-creator: phase 1 response - from the auth service.\n\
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

/// Đường dẫn mặc định của script phase 1 (menu ISO) do SEZOY binary phục vụ.
pub const DEFAULT_SEZOY_PHASE1_PATH: &str = "/sezoy/phase1.ipxe";

/// Kiểm **hợp đồng** giữa hai pha: script pha 1 phải trỏ tới dịch vụ xác thực,
/// và script nó trả về phải trỏ tới **SEZOY**, không phải chính nó.
///
/// Trả danh sách vi phạm (rỗng = hợp lệ). Đây là chỗ mã hoá luật owner "dịch
/// vụ xác thực **không** phục vụ boot (`OD-011`/`OD-124`)".
pub fn check_contract(phase1: &str, saas_response: &str, auth: &SaasAuth) -> Vec<String> {
    let mut v = Vec::new();
    let a = auth.auth_url();
    if !phase1.contains(&a) {
        v.push(format!("phase1 does not point to the auth service ({a})"));
    }
    // Pha 1 KHONG duoc tro thang toi SEZOY (bo qua xac thuc).
    if phase1.contains("/sezoy/") {
        v.push("phase1 points to SEZOY — SKIP authentication".to_string());
    }
    // Phan hoi cua dich vu xac thuc PHAI tro toi SEZOY.
    if !saas_response.contains("/sezoy/") {
        v.push("the response does not point to SEZOY".to_string());
    }
    // Va KHONG duoc tro lai chinh dich vu xac thuc (vong lap / no phuc vu boot).
    let saas_host = auth.saas_base.trim_end_matches('/');
    if saas_response.contains(&format!("chain {saas_host}")) {
        v.push("the response points back to the auth service itself — it does NOT serve boot".to_string());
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
        assert!(u.contains("uuid=${uuid}"), "phai gui dinh danh may: {u}");
        // Base co '/' cuoi khong sinh '//'.
        let a = SaasAuth::new("https://saas.tekdt.org/", "T");
        assert!(
            a.auth_url().starts_with("https://saas.tekdt.org/auth/T?"),
            "{}",
            a.auth_url()
        );
    }

    /// URL pha 1 phai mang DU thong tin dich vu can de (a) gan/kiem dinh danh
    /// bo mach, (b) chon SEZOY binary dung arch.
    #[test]
    fn auth_url_carries_uuid_and_arch() {
        let u = auth().auth_url();
        for need in ["uuid=${uuid}", "arch=${buildarch}", "platform=${platform}"] {
            assert!(u.contains(need), "thieu {need} trong {u}");
        }
    }

    /// KHONG duoc dung serial lam khoa — do that tren QEMU cho SERIAL rong,
    /// va nguoi dung co the thay linh kien.
    #[test]
    fn auth_url_does_not_use_serial() {
        let u = auth().auth_url();
        assert!(
            !u.contains("serial"),
            "khong duoc dung serial lam khoa: {u}"
        );
    }

    #[test]
    fn phase1_chains_to_auth_service_only() {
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
            "phan hoi khong duoc tro ve dich vu xac thuc: {r}"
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
    fn contract_catches_phase1_bypassing_auth() {
        let a = auth();
        // Pha 1 tro thang SEZOY => bo qua xac thuc.
        let bad = "#!ipxe\nchain http://198.51.100.7/sezoy/phase1.ipxe\n";
        let r = render_saas_response("http://198.51.100.7", DEFAULT_SEZOY_PHASE1_PATH);
        let v = check_contract(bad, &r, &a);
        assert!(v.iter().any(|s| s.contains("SKIP authentication")), "{v:?}");
    }

    #[test]
    fn contract_catches_auth_serving_boot() {
        let a = auth();
        let p1 = render_phase1(&a);
        // Phan hoi tro lai chinh dich vu => no dang phuc vu boot.
        let bad = "#!ipxe\nchain https://saas.tekdt.org/sezoy/phase1.ipxe\n";
        let v = check_contract(&p1, bad, &a);
        assert!(
            v.iter().any(|s| s.contains("does NOT serve boot")),
            "phai bat duoc dich vu phuc vu boot: {v:?}"
        );
    }

    #[test]
    fn contract_catches_missing_sezoy_hop() {
        let a = auth();
        let p1 = render_phase1(&a);
        let bad = "#!ipxe\necho nothing\n";
        let v = check_contract(&p1, bad, &a);
        assert!(v.iter().any(|s| s.contains("does not point to SEZOY")), "{v:?}");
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

#[cfg(test)]
mod od177_child_base_tests {
    use super::SaasAuth;

    /// `OD-177`: owner chốt mọi firmware xác thực child qua `http://child.tekdt.org`.
    /// Base con phải sinh URL `http://` (không https) tới đúng host child.
    #[test]
    fn child_base_produces_http_url() {
        let a = SaasAuth::new("http://child.tekdt.org", "PUBTOKEN123");
        let u = a.auth_url();
        assert!(
            u.starts_with("http://child.tekdt.org/auth/PUBTOKEN123?"),
            "{u}"
        );
        assert!(!u.contains("https://"), "pha-1 khong duoc dung https: {u}");
        assert!(!u.contains("tekdt.org/auth") || u.starts_with("http://child."), "{u}");
    }

    /// Base con KHÔNG bao giờ chứa secret — chỉ `child_token_id` công khai.
    #[test]
    fn child_base_never_emits_secret() {
        let a = SaasAuth::new("http://child.tekdt.org", "PUBLICID");
        let u = a.auth_url();
        assert!(u.contains("/auth/PUBLICID?"), "{u}");
        assert!(!u.contains("SECRET"), "{u}");
    }
}
