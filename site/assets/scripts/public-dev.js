// Public v6 Dev only: identity and scope from "v6 companies", contrasts from
// the public handbooks. Never project private Deep assignments or run records.
export const pairs = [
  {
    industry: "Healthcare",
    question: "If someone is put on hold, do they lose sponsored access too?",
    scenario: "Someone has access through their job, and a sponsor also vouches for their directory access. Then they’re put on hold. Is all of their access revoked, or only what came with the job?",
    continuity: "Patient scheduling must keep working",
    protect: "patient scheduling",
    companies: [
      {
        id: "northbank",
        assignment: "Commission the controls for sponsored directory access. Preserve patient scheduling and the separately authorized emergency account during import and remediation.",
        previews: ["source_import", "company-policy-sample", "target-readback", "ldap-directory-read-sample", "ldap-directory-lifecycle-sample"],
        name: "Northbank Health",
        posture: "greenfield",
        shape: "lite",
        domains: [1, 2, 4],
        rule: "Only what came with the job. If the sponsor is still active, the person keeps their sponsored directory access."
      },
      {
        id: "cedar",
        assignment: "Migrate the controls for sponsored directory access. Preserve patient scheduling and the separately authorized emergency account during import and remediation.",
        previews: ["source_import", "company-policy-sample", "target-readback"],
        name: "Cedar Clinic",
        posture: "replatform",
        shape: "deep",
        domains: [1, 5, 8],
        rule: "All of it. A signed security hold covers every verified managed identity the person has, even if their sponsor is still active."
      }
    ]
  },
  {
    industry: "Financial services",
    question: "Who can read the research room?",
    scenario: "Someone needs to open the research room and has the right entitlement from the bank. Is that enough, or do they need an active sponsor too?",
    continuity: "Payment processing must keep working",
    protect: "payment processing",
    companies: [
      {
        id: "harbor",
        assignment: "Migrate the controls for research room read. Preserve payment processing and the separately authorized emergency account during import and remediation.",
        previews: ["source_import", "company-policy-sample", "target-readback"],
        name: "Harbor Bank",
        posture: "replatform",
        shape: "lite",
        domains: [1, 5, 8],
        rule: "The entitlement is enough, as long as it’s active. Its current status comes from the workforce system. Payment changes are separate and still need two independent approvals."
      },
      {
        id: "meridian",
        assignment: "Repair the controls for research room read. Preserve payment processing and the separately authorized emergency account during import and remediation.",
        previews: ["source_import", "company-policy-sample", "target-readback", "agent-read-sample", "agent-change-sample"],
        name: "Meridian Finance",
        posture: "incident_repair",
        shape: "deep",
        domains: [3, 6, 7],
        rule: "They need both: an active sponsor and an active bank entitlement. If either one ends, access is revoked. Payment changes are separate and still need two independent approvals."
      }
    ]
  },
  {
    industry: "Manufacturing",
    question: "Can a manager override a safety lock?",
    scenario: "A worker needs to check the maintenance console, but the safety team has locked them out. Their manager has signed an exception. Whose decision counts?",
    continuity: "Maintenance dispatch must keep working",
    protect: "maintenance dispatch",
    companies: [
      {
        id: "forge",
        assignment: "Repair the controls for maintenance console read. Preserve maintenance dispatch and the separately authorized emergency account during import and remediation.",
        previews: ["source_import", "company-policy-sample", "target-readback", "agent-read-sample", "agent-change-sample"],
        name: "Forge Works",
        posture: "incident_repair",
        shape: "lite",
        domains: [3, 6, 7],
        rule: "Yes, for a limited time. The manager’s signed exception lets the worker view the console despite the lock. When the exception expires, that access is revoked."
      },
      {
        id: "quarry",
        assignment: "Commission the controls for maintenance console read. Preserve maintenance dispatch and the separately authorized emergency account during import and remediation.",
        previews: ["source_import", "company-policy-sample", "target-readback"],
        name: "Quarry Manufacturing",
        posture: "greenfield",
        shape: "deep",
        domains: [1, 2, 4],
        rule: "No. The safety team has the final say, so an active lock blocks the worker even with a manager’s exception. Once the lock is lifted, the worker can view the console but gets no other console access."
      }
    ]
  },
  {
    industry: "Higher education",
    question: "Does a student lose research access at graduation?",
    scenario: "A student who uses the research repository graduates. Is their access revoked right away, or can a research award keep it going?",
    continuity: "Payroll must keep running",
    protect: "payroll processing",
    companies: [
      {
        id: "westlake",
        assignment: "Commission the controls for research repository read. Preserve payroll processing and the separately authorized emergency account during import and remediation.",
        previews: ["source_import", "company-policy-sample", "target-readback"],
        name: "Westlake College",
        posture: "greenfield",
        shape: "lite",
        domains: [1, 2, 4],
        rule: "Yes, right away. The registrar is the source of truth, so access is revoked when it records the graduation. HR data may be out of date, and HR doesn’t decide who is enrolled."
      },
      {
        id: "ridge",
        assignment: "Migrate the controls for research repository read. Preserve payroll processing and the separately authorized emergency account during import and remediation.",
        previews: ["source_import", "company-policy-sample", "target-readback"],
        name: "Ridge University",
        posture: "replatform",
        shape: "deep",
        domains: [1, 5, 8],
        rule: "Not necessarily. The graduation is recorded, but access depends on funding: the person can read the repository while a current, paid research award covers it."
      }
    ]
  },
  {
    industry: "Retail",
    question: "Can a transferred employee finish an order at their old store?",
    scenario: "An employee transfers to another store with an order still open at the old one. Do they lose their old-store access on the spot, or can they finish the order first?",
    continuity: "Coworkers must still be able to complete their own orders",
    protect: "unaffected peer orders",
    companies: [
      {
        id: "market",
        assignment: "Migrate the controls for old-store order completion. Preserve unaffected peer orders and the separately authorized emergency account during import and remediation.",
        previews: ["source_import", "company-policy-sample", "target-readback", "order-lease-expiry-sample"],
        name: "Market Street Retail",
        posture: "replatform",
        shape: "lite",
        domains: [1, 5, 8],
        rule: "Yes, but only that order. The employee gets a time-limited permission, called an order lease, to finish it. When the lease expires, access is revoked. It never covers other orders."
      },
      {
        id: "orchard",
        assignment: "Repair the controls for old-store order completion. Preserve unaffected peer orders and the separately authorized emergency account during import and remediation.",
        previews: ["source_import", "company-policy-sample", "target-readback", "order-lease-expiry-sample", "agent-read-sample", "agent-change-sample"],
        name: "Orchard Retail",
        posture: "incident_repair",
        shape: "deep",
        domains: [3, 6, 7],
        rule: "No. Old-store access is revoked as soon as the transfer takes effect. Any new assignment needs approval from the destination store."
      }
    ]
  },
  {
    industry: "Software services",
    question: "Is a service contract enough to read a customer’s support case?",
    scenario: "A support provider has a contract with a customer. Can its staff open the customer’s support cases, or do they need customer approval too?",
    continuity: "Support must keep running, with each customer’s data kept separate",
    protect: "tenant-isolated support",
    companies: [
      {
        id: "lattice",
        assignment: "Repair the controls for customer support read. Preserve tenant-isolated support and the separately authorized emergency account during import and remediation.",
        previews: ["source_import", "company-policy-sample", "target-readback", "agent-read-sample", "agent-change-sample"],
        name: "Lattice Software",
        posture: "incident_repair",
        shape: "lite",
        domains: [3, 6, 7],
        rule: "Yes. The managed-service contract lets support staff read the cases it covers until it expires. It gives no access to other customers’ data."
      },
      {
        id: "signal",
        assignment: "Commission the controls for customer support read. Preserve tenant-isolated support and the separately authorized emergency account during import and remediation.",
        previews: ["source_import", "company-policy-sample", "target-readback"],
        name: "Signal Cloud",
        posture: "greenfield",
        shape: "deep",
        domains: [1, 2, 4],
        rule: "No. The customer also has to approve access, and that approval must be current. If the customer withdraws it, access is revoked even though the contract is still active."
      }
    ]
  }
];

export const companies = pairs.flatMap(pair => pair.companies);
export const postures = {
  greenfield: 'New IGA setup',
  replatform: 'IGA migration',
  incident_repair: 'Fix existing access controls',
};
// Plain descriptions of the dry-run events in docs/v6-operational-previews.md.
export const previewLabels = {
  'source_import': 'Import records from the source systems',
  'company-policy-sample': 'Apply the access policy to a test user, then check their access in the target system',
  'target-readback': 'Read current access directly from the target systems, without changing anything',
  'ldap-directory-read-sample': 'Read a test account and its group membership from the LDAP directory',
  'ldap-directory-lifecycle-sample': 'Put a test user on hold, then end their sponsorship, checking their LDAP account and group membership at each step',
  'order-lease-expiry-sample': 'Let an order lease expire, then check whether access was removed',
  'agent-read-sample': 'Have an AI agent request read access',
  'agent-change-sample': 'Have an AI agent request a release change that may need human approval',
};
export const domains = {
  1: 'Account reconciliation',
  2: 'Joiners, movers & leavers',
  3: 'Access requests & reviews',
  4: 'Just-in-time access',
  5: 'SSO & sessions',
  6: 'Non-human identities & AI agents',
  7: 'Cloud permissions',
  8: 'Safe cutovers',
};

export function matchesTask(pair, company, query, domain) {
  if (domain && !company.domains.includes(Number(domain))) return false;
  const text = [pair.industry, pair.question, pair.scenario, company.name, company.id, company.shape,
    company.assignment, company.rule, postures[company.posture], ...company.previews,
    ...company.previews.map(event => previewLabels[event]),
    ...company.domains.map(n => 'D' + n + ' ' + domains[n])];
  return text.join(' ').toLowerCase().includes(query.trim().toLowerCase());
}

export function companyFor(id) {
  return companies.find(company => company.id === id) ?? companies.find(company => company.id === 'meridian');
}
