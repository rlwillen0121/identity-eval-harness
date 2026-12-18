//! Prints docs/v6-domain-witnesses.md from the compiled witness map.
fn main() {
    print!("{}", ib_v6::coverage::witness_doc());
}
