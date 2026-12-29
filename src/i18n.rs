//! `i18n.rs` — đa ngôn ngữ cho GUI creator (`OD-014`).
//!
//! Owner chốt GUI phải có **ít nhất Anh, Trung, Việt**, theo đúng pattern có
//! sẵn trong SEZOY: `LOCATES/{en,cn,vi}.json` với `metadata` + `translations`
//! ([`ui/utils/language_manager.py`](../../../ui/utils/language_manager.py)).
//!
//! **Copy pattern, không import** (Creator là repo riêng). Khác bản Python đọc
//! file lúc chạy, ở đây JSON được **nhúng lúc build** bằng [`include_str!`] ⇒
//! binary tự chứa, không phụ thuộc đường dẫn file lúc chạy, không đọc được từ
//! ngoài.
//!
//! Module thuần dữ liệu + tra cứu; view HTTP (`httpview.rs`) chịu trách nhiệm
//! hiển thị.

/// Ngôn ngữ mặc định khi không chọn / mã lạ.
pub const DEFAULT_LANG: &str = "en";

/// Danh sách `(code, tên hiển thị gốc)` — dùng cho `<select>`.
pub const LANGS: [(&str, &str); 3] = [("en", "English"), ("cn", "简体中文"), ("vi", "Tiếng Việt")];

const EN: &str = include_str!("../LOCATES/en.json");
const CN: &str = include_str!("../LOCATES/cn.json");
const VI: &str = include_str!("../LOCATES/vi.json");

/// JSON của **một** ngôn ngữ; `None` nếu mã lạ (view trả 404).
pub fn locale_json(lang: &str) -> Option<&'static str> {
    match lang {
        "en" => Some(EN),
        "cn" => Some(CN),
        "vi" => Some(VI),
        _ => None,
    }
}

/// Bundle để nhúng vào HTML: `{"en":{...},"cn":{...},"vi":{...}}`.
///
/// Không `escape` vì các file là JSON hợp lệ do repo kiểm soát; dùng trực tiếp
/// làm literal `const I18N=...;` trong `<script>`.
pub fn bundle_json() -> String {
    format!("{{\"en\":{EN},\"cn\":{CN},\"vi\":{VI}}}")
}

/// `true` ⇔ mã nằm trong [`LANGS`].
pub fn is_supported(lang: &str) -> bool {
    LANGS.iter().any(|(code, _)| *code == lang)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::collections::BTreeSet;

    fn translations(j: &str) -> Value {
        let v: Value = serde_json::from_str(j).expect("JSON hop le");
        v.get("translations").cloned().expect("co translations")
    }

    fn keys(j: &str) -> BTreeSet<String> {
        let v: Value = serde_json::from_str(j).unwrap();
        v["translations"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect()
    }

    #[test]
    fn each_locale_parses_with_metadata_and_translations() {
        for (code, name) in LANGS {
            let j = locale_json(code).expect("co JSON");
            let v: Value = serde_json::from_str(j).expect("JSON hop le");
            assert_eq!(v["metadata"]["code"], code);
            assert_eq!(v["metadata"]["name"], name);
            let t = translations(j);
            let obj = t.as_object().unwrap();
            assert!(!obj.is_empty(), "{code} khong rong");
            for (k, val) in obj {
                assert!(
                    val.as_str().map(|s| !s.trim().is_empty()).unwrap_or(false),
                    "{code}.{k} rong"
                );
            }
        }
    }

    #[test]
    fn all_locales_have_identical_key_sets() {
        let base = keys(EN);
        assert!(!base.is_empty());
        assert_eq!(keys(CN), base, "cn lech khoa");
        assert_eq!(keys(VI), base, "vi lech khoa");
    }

    #[test]
    fn locale_json_rejects_unknown() {
        assert!(locale_json("xx").is_none());
        assert!(locale_json("").is_none());
    }

    #[test]
    fn bundle_has_three_languages() {
        let b = bundle_json();
        let v: Value = serde_json::from_str(&b).expect("bundle JSON hop le");
        for (code, _) in LANGS {
            assert!(v.get(code).is_some(), "thieu {code}");
        }
    }

    #[test]
    fn is_supported_matches_langs() {
        assert!(is_supported("en"));
        assert!(is_supported("cn"));
        assert!(is_supported("vi"));
        assert!(!is_supported("fr"));
    }

    #[test]
    fn signed_in_labels_do_not_expose_token_kind() {
        // Nguoi dung dang nhap bang tai khoan/mat khau khong duoc thay chu
        // "parent token"/"child token" trong nhan trang thai.
        for (code, _) in LANGS {
            let j = locale_json(code).unwrap();
            let t = translations(j);
            for key in [
                "state_have_parent_token",
                "state_have_child_token",
                "state_configured",
            ] {
                let label = t[key].as_str().unwrap().to_lowercase();
                assert!(
                    !label.contains("token") && !label.contains("parent") && !label.contains("child"),
                    "{code}.{key} lo loai token: {label}"
                );
            }
        }
    }
}
