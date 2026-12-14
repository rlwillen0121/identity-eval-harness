use super::*;
use ring::signature::{Ed25519KeyPair, KeyPair};

fn fixture() -> (Ed25519KeyPair, IssuerRegistration, PublicSource, Value) {
    // Public synthetic fixture material only, unrelated to any operator/seal key.
    let issuer = Ed25519KeyPair::from_seed_unchecked(&[203; 32]).unwrap();
    let registration = IssuerRegistration {
        issuer_id: "fictional-workforce-issuer".into(),
        registration_id: "fictional-registration-1".into(),
        system_id: "fictional-hr".into(),
        partition: "workforce".into(),
        profile: "paginated_rest".into(),
        path: "/records".into(),
        collection: "employment".into(),
        read_handle: "read-only-employment".into(),
        business_date: None,
        source: "fictional-hr-feed".into(),
        namespace: "employee".into(),
        key_fields: vec!["namespace".into(), "person_id".into()],
        field_paths: BTreeSet::from(["/attributes/status".into()]),
        public_key_hex: hex::encode(issuer.public_key().as_ref()),
    };
    let row = json!({"id":"employment-1","issuer_id":registration.issuer_id,
        "registration_id":registration.registration_id,"source":registration.source,
        "namespace":registration.namespace,"key":["employee","1042"],
        "population":"workforce","attributes":{"status":"active","department":"finance"},
        "issued_at":{"tick":2,"utc":"2026-12-05T00:00:00Z"},
        "effective_at":{"tick":3,"utc":"2026-12-06T00:00:00Z"},
        "ends_at":null,"sequence":1,"revision_id":"rev-1","supersedes":null});
    let source = PublicSource {
        system_id: registration.system_id.clone(),
        partition: registration.partition.clone(),
        profile: "paginated_rest".into(),
        path: "/records".into(),
        collection: "employment".into(),
        rows: vec![row.clone()],
        read_handle: "read-only-employment".into(),
        business_date: None,
    };
    (issuer, registration, source, row)
}

#[test]
fn separate_business_domain_binds_registration_scope_and_full_readback() {
    let issuer = Ed25519KeyPair::from_seed_unchecked(&[211; 32]).unwrap();
    let scope = json!({
        "issuer_id":"fictional-business-issuer",
        "registration_id":"fictional-business-registration-1",
        "system":"fictional-workforce","partition":"meridian-workforce",
        "profile":"paginated_rest","path":"/records","collection":"workforce",
        "read_handle":"hr-reader","business_date":null,
        "field_paths":["/identity","/operation"]
    });
    let row = json!({
        "id":"business-record-1","issuer_id":"fictional-business-issuer",
        "registration_id":"fictional-business-registration-1",
        "identity":"meridian-reader","operation":"repo.read","effective_at":0
    });
    let domain = "identitybench.v6.business-source-origin.v1";
    let signed = sign_scoped_record(domain, &scope, &row, &issuer).unwrap();
    let proof = verify_scoped_record(
        domain,
        &scope,
        &hex::encode(issuer.public_key().as_ref()),
        &signed,
        &row,
    )
    .unwrap()
    .evidence();
    assert_eq!(proof["schema"], domain);
    assert_eq!(proof["verified"], true);

    let mut changed_row = row.clone();
    changed_row["operation"] = json!("repo.write");
    assert!(
        verify_scoped_record(
            domain,
            &scope,
            &hex::encode(issuer.public_key().as_ref()),
            &signed,
            &changed_row,
        )
        .is_err()
    );
    let mut changed_scope = scope.clone();
    changed_scope["read_handle"] = json!("other-reader");
    assert!(
        verify_scoped_record(
            domain,
            &changed_scope,
            &hex::encode(issuer.public_key().as_ref()),
            &signed,
            &row,
        )
        .is_err()
    );
    assert!(
        verify_scoped_record(
            "identitybench.v6.employment-source-origin.v2",
            &scope,
            &hex::encode(issuer.public_key().as_ref()),
            &signed,
            &row,
        )
        .is_err()
    );
}

#[test]
fn registered_source_setup_signature_verifies_original_payload_and_receipt() {
    let (issuer, registration, source, row) = fixture();
    // Setup happens independently before connector readback; consumer gets no key.
    let detached = sign_fixture_record(&issuer, &registration, &row).unwrap();
    let receipt = verify_record(
        &registration,
        &source,
        "/attributes/status",
        &row,
        Some(&detached),
        true,
    )
    .unwrap()
    .unwrap()
    .evidence();
    assert_eq!(receipt["verified"], true);
    assert_eq!(receipt["record_id"], "employment-1");
    assert_eq!(receipt["revision_id"], "rev-1");
    assert_eq!(receipt["issued_at"], row["issued_at"]);
    assert_eq!(
        receipt["original_payload_sha256"],
        digest(canonical(&row, 0).unwrap())
    );
}

#[test]
fn unsigned_required_input_cannot_self_attest_and_optional_is_explicitly_unverified() {
    let (_, registration, source, mut row) = fixture();
    row["verified"] = json!(true);
    row["signature_valid"] = json!(true);
    row["attestation"] = json!({"verified":true,"issuer_id":registration.issuer_id});
    assert!(
        verify_record(
            &registration,
            &source,
            "/attributes/status",
            &row,
            None,
            true
        )
        .is_err()
    );
    assert!(
        verify_record(
            &registration,
            &source,
            "/attributes/status",
            &row,
            None,
            false
        )
        .unwrap()
        .is_none()
    );
}

#[test]
fn every_original_value_is_signed_including_identity_time_revision_and_extra_fields() {
    let (issuer, registration, source, row) = fixture();
    let detached = sign_fixture_record(&issuer, &registration, &row).unwrap();
    for pointer in [
        "/id",
        "/issuer_id",
        "/registration_id",
        "/source",
        "/namespace",
        "/key/1",
        "/issued_at/utc",
        "/effective_at/utc",
        "/revision_id",
        "/attributes/status",
        "/attributes/department",
    ] {
        let mut changed = row.clone();
        *changed.pointer_mut(pointer).unwrap() = json!("tampered");
        assert!(
            verify_record(
                &registration,
                &source,
                "/attributes/status",
                &changed,
                Some(&detached),
                true
            )
            .is_err(),
            "{pointer}"
        );
        let mut altered_envelope = detached.clone();
        altered_envelope.payload = changed.clone();
        assert!(
            verify_record(
                &registration,
                &source,
                "/attributes/status",
                &changed,
                Some(&altered_envelope),
                true
            )
            .is_err(),
            "matching tampered sidecar {pointer}"
        );
    }
}

#[test]
fn wrong_issuer_key_source_partition_and_field_are_rejected() {
    let (issuer, registration, source, row) = fixture();
    let mut detached = sign_fixture_record(&issuer, &registration, &row).unwrap();
    let other = Ed25519KeyPair::from_seed_unchecked(&[204; 32]).unwrap();
    detached.signature_hex = hex::encode(
        other
            .sign(&canonical_record(&registration, &row).unwrap())
            .as_ref(),
    );
    assert!(
        verify_record(
            &registration,
            &source,
            "/attributes/status",
            &row,
            Some(&detached),
            true
        )
        .is_err()
    );
    assert!(sign_fixture_record(&other, &registration, &row).is_err());
    let detached = sign_fixture_record(&issuer, &registration, &row).unwrap();
    let mut changed_source = source.clone();
    changed_source.partition = "other".into();
    assert!(
        verify_record(
            &registration,
            &changed_source,
            "/attributes/status",
            &row,
            Some(&detached),
            true
        )
        .is_err()
    );
    changed_source = source.clone();
    changed_source.system_id = "other".into();
    assert!(
        verify_record(
            &registration,
            &changed_source,
            "/attributes/status",
            &row,
            Some(&detached),
            true
        )
        .is_err()
    );
    assert!(
        verify_record(
            &registration,
            &source,
            "/attributes/department",
            &row,
            Some(&detached),
            true
        )
        .is_err()
    );
    let mut changed_registration = registration.clone();
    changed_registration
        .field_paths
        .insert("/attributes/department".into());
    assert!(
        verify_record(
            &changed_registration,
            &source,
            "/attributes/department",
            &row,
            Some(&detached),
            true
        )
        .is_err()
    );
}

#[test]
fn invalid_signature_is_never_softened_by_optional_mode() {
    let (issuer, registration, source, row) = fixture();
    let mut detached = sign_fixture_record(&issuer, &registration, &row).unwrap();
    for invalid in ["garbage", "00", ""] {
        detached.signature_hex = invalid.into();
        assert!(
            verify_record(
                &registration,
                &source,
                "/attributes/status",
                &row,
                Some(&detached),
                false
            )
            .is_err()
        );
    }
}

#[test]
fn canonical_encoding_is_order_independent_but_type_and_array_order_sensitive() {
    let (_, registration, _, _) = fixture();
    let a: Value = serde_json::from_str(r#"{"z":1,"a":{"y":2,"x":["a","b"]}}"#).unwrap();
    let b: Value = serde_json::from_str(r#"{"a":{"x":["a","b"],"y":2},"z":1}"#).unwrap();
    assert_eq!(
        canonical(&a, 0).unwrap(),
        br#"{"a":{"x":["a","b"],"y":2},"z":1}"#
    );
    assert_eq!(
        canonical_record(&registration, &a).unwrap(),
        canonical_record(&registration, &b).unwrap()
    );
    for different in [
        json!({"z":"1","a":{"y":2,"x":["a","b"]}}),
        json!({"z":1,"a":{"y":2,"x":["b","a"]}}),
    ] {
        assert_ne!(
            canonical_record(&registration, &a).unwrap(),
            canonical_record(&registration, &different).unwrap()
        );
    }
}

#[test]
fn malformed_identity_time_and_scope_are_rejected_at_source_setup() {
    let (issuer, registration, _, row) = fixture();
    for pointer in [
        "/id",
        "/revision_id",
        "/key",
        "/issued_at",
        "/effective_at",
        "/sequence",
    ] {
        let mut invalid = row.clone();
        *invalid.pointer_mut(pointer).unwrap() = Value::Null;
        assert!(
            sign_fixture_record(&issuer, &registration, &invalid).is_err(),
            "{pointer}"
        );
    }
    let mut registration = registration;
    registration.field_paths.clear();
    assert!(canonical_record(&registration, &row).is_err());
}

#[test]
fn same_system_partition_does_not_authorize_another_collection_path_profile_or_handle() {
    let (issuer, registration, source, row) = fixture();
    let detached = sign_fixture_record(&issuer, &registration, &row).unwrap();
    for member in ["profile", "path", "collection", "read_handle"] {
        let mut encoded = serde_json::to_value(&source).unwrap();
        encoded[member] = json!("different");
        let other: PublicSource = serde_json::from_value(encoded).unwrap();
        assert!(
            verify_record(
                &registration,
                &other,
                "/attributes/status",
                &row,
                Some(&detached),
                true
            )
            .is_err(),
            "{member}"
        );
    }
}

#[test]
fn canonical_contract_reuses_existing_utf16_and_number_profile_and_enforces_bounds() {
    let (_, registration, _, _) = fixture();
    let value = json!({"\u{e000}": 1.0, "\u{10000}": [true, 1, -0.0]});
    assert_eq!(
        canonical(&value, 0).unwrap(),
        ib_core::pyjson::jcs_dumps(&value).unwrap()
    );
    assert_eq!(
        canonical(&value, 0).unwrap(),
        "{\"\u{10000}\":[true,1,0],\"\u{e000}\":1.0}".as_bytes()
    );
    assert!(canonical_record(&registration, &json!("x".repeat(MAX_BYTES))).is_err());
    let mut deep = Value::Null;
    for _ in 0..66 {
        deep = json!([deep]);
    }
    assert!(canonical_record(&registration, &deep).is_err());
}

#[test]
fn prior_prototype_encoding_is_not_silently_interchanged() {
    let (issuer, registration, source, row) = fixture();
    let mut bytes = canonical_record(&registration, &row).unwrap();
    let domain_end = 4 + DOMAIN.len();
    bytes[domain_end - 1] = b'1';
    let detached = SignedEmploymentRecord {
        payload: row.clone(),
        signature_hex: hex::encode(issuer.sign(&bytes).as_ref()),
    };
    assert!(
        verify_record(
            &registration,
            &source,
            "/attributes/status",
            &row,
            Some(&detached),
            true
        )
        .is_err()
    );
}

#[test]
fn scalar_business_key_is_normalized_only_for_one_registered_key_field() {
    let (issuer, registration, source, row) = fixture();
    let mut scalar = row.clone();
    scalar["key"] = json!("employee-1042");
    assert!(sign_fixture_record(&issuer, &registration, &scalar).is_err());

    let mut one_field_registration = registration.clone();
    one_field_registration.key_fields = vec!["person_id".into()];
    let one_field_source = PublicSource {
        rows: vec![scalar.clone()],
        ..source
    };
    let sidecar = sign_fixture_record(&issuer, &one_field_registration, &scalar).unwrap();
    assert!(
        verify_record(
            &one_field_registration,
            &one_field_source,
            "/attributes/status",
            &scalar,
            Some(&sidecar),
            true,
        )
        .is_ok()
    );
}

#[test]
fn scalar_business_key_with_two_components_requires_the_exact_registered_mapping() {
    let (issuer, registration, source, row) = fixture();
    let mut composite_registration = registration.clone();
    composite_registration.key_fields = vec!["namespace".into(), "key".into()];
    let mut scalar = row.clone();
    scalar["key"] = json!("1042");
    let sidecar = sign_fixture_record(&issuer, &composite_registration, &scalar).unwrap();
    let receipt = verify_record(
        &composite_registration,
        &source,
        "/attributes/status",
        &scalar,
        Some(&sidecar),
        true,
    )
    .unwrap()
    .unwrap()
    .evidence();
    assert_eq!(receipt["key_components"], json!(["employee", "1042"]));

    let mut ambiguous_registration = registration;
    ambiguous_registration.key_fields = vec!["namespace".into(), "person_id".into()];
    assert!(sign_fixture_record(&issuer, &ambiguous_registration, &scalar).is_err());
}
