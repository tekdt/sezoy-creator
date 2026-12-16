//! Sinh script iPXE 2 pha ra file de kiem cheo bang boot that.
use sezoy_creator::ipxeauth::*;
fn main() {
    let a = SaasAuth::new("http://10.0.2.2:18091", "CHILDTOKEN123");
    let p1 = render_phase1(&a);
    std::fs::write(r"D:\sezoy-lab\auth\tftp\boot.ipxe", &p1).unwrap();
    let r = render_saas_response("http://10.0.2.2:18090", DEFAULT_SEZOY_PHASE1_PATH);
    std::fs::write(r"D:\sezoy-lab\auth\saas-response.ipxe", &r).unwrap();
    println!("=== PHASE 1 (correct media) ===\n{p1}");
    println!("=== SAAS RESPONSE (SaaS tra ve) ===\n{r}");
    let v = check_contract(&p1, &r, &a);
    println!("contract violations: {:?}", v);
}
