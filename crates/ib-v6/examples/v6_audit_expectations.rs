//! Prints docs/v6-audit-expectations.md: the format generated from the compiled audit
//! vocabulary, followed by the page's hand-written operator runbook.
fn main() {
    let page = include_str!("../../../docs/v6-audit-expectations.md");
    let runbook = page
        .find(ib_v6::audit::OPERATOR_RUNBOOK_HEADING)
        .map_or("", |start| &page[start..]);
    print!("{}{runbook}", ib_v6::audit::vocabulary_doc());
}
