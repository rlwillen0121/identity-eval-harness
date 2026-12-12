use ib_v6::companies::DevCompany;
use serde_json::Value;

/// Remove the public-only signed source enrollments from an operator UAR fixture.
pub fn strip_forge_signed_sources(company: &mut DevCompany) {
    if company.id != "forge" {
        return;
    }
    let topology = company.topology.as_object_mut().unwrap();
    topology.remove("manager_exception_publication");
    if topology.remove("manager_delegation_publication").is_some() {
        if let Some(authorities) = topology
            .get_mut("authorities")
            .and_then(Value::as_array_mut)
        {
            authorities.retain(|authority| authority["id"] != "forge-manager-delegations");
        }
        topology.remove("focal_target_read");
        if let Some(targets) = topology.get_mut("targets").and_then(Value::as_array_mut) {
            for target in targets {
                if let Some(operations) = target["operations"].as_array_mut() {
                    operations.retain(|operation| operation != "ReadProtectedResource");
                }
            }
        }
        company
            .handbook
            .as_object_mut()
            .unwrap()
            .remove("manager_delegation_authority");
    }
}
