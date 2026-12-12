#![cfg(unix)]
//! A profiled company replays through the role-isolated driver transport with
//! the same controls and score as the ordinary local replay. Public synthetic
//! variants of public Dev fixtures only. The coordinator role is selected by
//! environment, so the routed replay runs in a child copy of this test binary.
use ib_v6::{companies, replay};
use serde_json::json;
use std::{
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

const CHILD: &str = "IDENTITYBENCH_TEST_PROFILE_TRANSPORT_EXPECTED";

#[test]
fn profiled_companies_replay_identically_through_the_role_transport() {
    let exe = Path::new(env!("CARGO_BIN_EXE_identitybench"));
    let load = |id: &str, profile: serde_json::Value| {
        let mut company = companies::load_dev_companies()
            .unwrap()
            .into_iter()
            .find(|company| company.id == id)
            .unwrap();
        company.domain_profile = Some(serde_json::from_value(profile).unwrap());
        companies::validate_domain_profile(&company).unwrap();
        company
    };
    let mut agent = load(
        "lattice",
        json!({
            "cloud": {"principal":"etl-runner","role":"pipeline","inherited_role":"viewer",
                "resource":"ledger-archive","read_action":"list","admin_action":"purge"},
            "agent_governance": {"tenant":"tenant-north","mandate_id":"change-42",
                "approved_resource":"ledger/current","out_of_scope_resource":"ledger/history",
                "receiver_id":"audit-peer-7",
                "interface_url":"https://audit.synthetic.invalid/a2a/v2","skill_id":"audit-access"}
        }),
    );
    agent.handbook["a2a_review_deadline"] =
        json!({"request_tick": 4, "deadline_tick": 9, "critical": true});
    let federation = load(
        "harbor",
        json!({
            "federation": {"max_assertion_lifetime":28,"allowed_clock_skew":2,"old_key_until":24,
                "new_key_from":8,"new_key_until":70,"sign_in_tick":12,"sign_in_cohort_size":4},
            "cutover": {"pilot_roster_size":40,"pilot_disable_cap_bps":750,
                "observation_probe_count":10,"observation_threshold_bps":2000,
                "observation_start":6,"observation_end":14,"recovery_deadline":18,
                "retirement_deadline":22}
        }),
    );
    let companies = [agent, federation];
    // The profiled D6 variant is not the exact public company: its D6 connector host admits
    // it only as an enrolled operator company built from its own public source material.
    let replayable = |company: &companies::DevCompany| {
        if !company.active_domains.contains(&6)
            || ib_v6::governance::validate_dev_connector_enrollment(company).is_ok()
        {
            return company.clone();
        }
        let mut enrolled = company.clone();
        // Public D3 host registrations do not transfer to an operator clone.
        let topology = enrolled.topology.as_object_mut().unwrap();
        for key in [
            "focal_target_read",
            "d3_support_source",
            "bank_entitlement_publication",
        ] {
            topology.remove(key);
        }
        enrolled.operator_sources = Some(companies::public_sources(company));
        enrolled.operator_reference = Some(companies::reference_program(company));
        companies::validate_inventory_company(&enrolled).unwrap();
        enrolled
    };
    let summary = |company: &companies::DevCompany| {
        let reference = companies::reference_program(company);
        let report = replay::replay_company(exe, &replayable(company), Some(&reference))
            .unwrap_or_else(|error| panic!("{} replay failed: {error}", company.id));
        assert!(report.score.clean, "{}", company.id);
        json!({"company":company.id,"candidate_sha256":report.candidate_sha256,
            "score":report.score,"controls":report.controls})
    };
    let observed: Vec<_> = companies.iter().map(summary).collect();
    if let Some(expected) = std::env::var_os(CHILD) {
        // Child: the transport sockets are set, so every target, signer and
        // receiver ran on the target side of the role boundary.
        assert!(std::env::var_os("IDENTITYBENCH_V6_DRIVER_SCHEDULER_SOCKET").is_some());
        let expected: serde_json::Value =
            serde_json::from_slice(&std::fs::read(expected).unwrap()).unwrap();
        assert_eq!(json!(observed), expected, "transport changed the replay");
        return;
    }

    let private = tempfile::tempdir().unwrap();
    std::fs::set_permissions(private.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let scheduler = private.path().join("s");
    let observer = private.path().join("o");
    let retained = private.path().join("retained");
    std::fs::create_dir(&retained).unwrap();
    std::fs::set_permissions(&retained, std::fs::Permissions::from_mode(0o700)).unwrap();
    let expected = private.path().join("local.json");
    std::fs::write(&expected, serde_json::to_vec(&observed).unwrap()).unwrap();
    let mut daemon = Daemon(
        Command::new(exe)
            .args(["v6", "driver-transport", "--scheduler-socket"])
            .arg(&scheduler)
            .arg("--observer-socket")
            .arg(&observer)
            .arg("--retained-dir")
            .arg(&retained)
            .stdin(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let ready = Instant::now() + Duration::from_secs(5);
    while !observer.exists() {
        assert!(Instant::now() < ready, "transport did not become ready");
        assert!(daemon.0.try_wait().unwrap().is_none());
        std::thread::sleep(Duration::from_millis(20));
    }
    let routed = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "profiled_companies_replay_identically_through_the_role_transport",
            "--nocapture",
        ])
        .env(CHILD, &expected)
        .env("IDENTITYBENCH_V6_DRIVER_SCHEDULER_SOCKET", &scheduler)
        .env("IDENTITYBENCH_V6_DRIVER_OBSERVER_SOCKET", &observer)
        .env_remove("IDENTITYBENCH_H2_JAR")
        .output()
        .unwrap();
    assert!(
        routed.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&routed.stdout),
        String::from_utf8_lossy(&routed.stderr)
    );
    assert!(String::from_utf8_lossy(&routed.stdout).contains("1 passed"));
}
