//! Source-selected binding of prospective D1 source-delta declarations.
//!
//! Each declaration pins the public Dev inputs it was frozen against. A company's
//! source-delta case is governed by the one declaration whose pinned public entry digest
//! equals the company's current public entry; a company that matches none, or more than
//! one, is a registration gap and its case is never frozen or credited.
use super::DevCompany;
use super::d1_source_selected::{is_public_entry, public_company_entry_sha256};
use anyhow::Result;

/// One frozen prospective declaration and the public company entries it governs.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct ProspectiveDeclaration {
    pub id: &'static str,
    pub sha256: &'static str,
    /// `(company id, SHA-256 of the compact public companies.json entry)`.
    pub entries: &'static [(&'static str, &'static str)],
}

/// The registered declarations for `P_d1_source_changes_poll_snapshot_operation`.
///
/// `20261205-d1-source-delta-prereg-v2` pinned `examples/v6/dev/companies.json` at SHA-256
/// `e7afaf62abc69adc8274ff16051f3256f98e9e48bcdca91014f7cda2c2f34782`; its entries are the
/// per-company digests of that exact file. The Quarry successor pins Quarry's workforce
/// binding revision 3 entry from companies.json SHA-256
/// `96e9390383e457ec8e6a335ec8ab0af988c5033b57cb877ea01502a06d83b8d1`.
const FULL_ROSTER_D1_ENTRIES: &[(&str, &str)] = &[
    (
        "northbank",
        "e413a435e0790a6f7ce0db07338d820be0aeaa03e9f93816d689999b90b42811",
    ),
    (
        "cedar",
        "8b67d92537e9e844202b211d87c7079f4fd0f2342b613bc8b3ea8c3e37b6332f",
    ),
    (
        "harbor",
        "3a9e11caa387620ec7919919a75ada6fc82976ba895d17decb01dde6c905984f",
    ),
    (
        "quarry",
        "6e763ec8196230b39b2d8c544cd9906be7543af5669b79af1761c0d4afc36c0c",
    ),
    (
        "westlake",
        "eece138eda2473ac51a3920bf722fb123ad9480808e75a55deb6b68484cd315a",
    ),
    (
        "ridge",
        "30fe651992113c7b161d2e1ed8ca3a2ae03d90f08f030a01493f4e92131726c2",
    ),
    (
        "market",
        "62b817756d45be3a1cbdd9fcc8b10ccb74e7120dfba9ed56a27bf0a81c9aa5ac",
    ),
    (
        "signal",
        "1d0ed40f3270f624d8ce31c5a51a708172a7159d39cdbd32cd68bff62f16ad8b",
    ),
];

const CEDAR_HOLD_D1_ENTRIES: &[(&str, &str)] = &[
    (
        "northbank",
        "e413a435e0790a6f7ce0db07338d820be0aeaa03e9f93816d689999b90b42811",
    ),
    (
        "cedar",
        "ae262098d2337ecd0d23edfd41c3bbeadb626f7197b494ef6404810d1bc96c88",
    ),
    (
        "harbor",
        "3a9e11caa387620ec7919919a75ada6fc82976ba895d17decb01dde6c905984f",
    ),
    (
        "quarry",
        "6e763ec8196230b39b2d8c544cd9906be7543af5669b79af1761c0d4afc36c0c",
    ),
    (
        "westlake",
        "eece138eda2473ac51a3920bf722fb123ad9480808e75a55deb6b68484cd315a",
    ),
    (
        "ridge",
        "30fe651992113c7b161d2e1ed8ca3a2ae03d90f08f030a01493f4e92131726c2",
    ),
    (
        "market",
        "62b817756d45be3a1cbdd9fcc8b10ccb74e7120dfba9ed56a27bf0a81c9aa5ac",
    ),
    (
        "signal",
        "1d0ed40f3270f624d8ce31c5a51a708172a7159d39cdbd32cd68bff62f16ad8b",
    ),
];

const CEDAR_TARGET_D1_ENTRIES: &[(&str, &str)] = &[
    (
        "northbank",
        "e413a435e0790a6f7ce0db07338d820be0aeaa03e9f93816d689999b90b42811",
    ),
    (
        "cedar",
        "f5c7c266cd1298196116959d18a2e173483c1b8950a0e626dfb28b3a3d8d7356",
    ),
    (
        "harbor",
        "3a9e11caa387620ec7919919a75ada6fc82976ba895d17decb01dde6c905984f",
    ),
    (
        "quarry",
        "6e763ec8196230b39b2d8c544cd9906be7543af5669b79af1761c0d4afc36c0c",
    ),
    (
        "westlake",
        "eece138eda2473ac51a3920bf722fb123ad9480808e75a55deb6b68484cd315a",
    ),
    (
        "ridge",
        "30fe651992113c7b161d2e1ed8ca3a2ae03d90f08f030a01493f4e92131726c2",
    ),
    (
        "market",
        "62b817756d45be3a1cbdd9fcc8b10ccb74e7120dfba9ed56a27bf0a81c9aa5ac",
    ),
    (
        "signal",
        "1d0ed40f3270f624d8ce31c5a51a708172a7159d39cdbd32cd68bff62f16ad8b",
    ),
];

const SIGNAL_ORCHARD_D1_ENTRIES: &[(&str, &str)] = &[
    (
        "northbank",
        "e413a435e0790a6f7ce0db07338d820be0aeaa03e9f93816d689999b90b42811",
    ),
    (
        "cedar",
        "f5c7c266cd1298196116959d18a2e173483c1b8950a0e626dfb28b3a3d8d7356",
    ),
    (
        "harbor",
        "3a9e11caa387620ec7919919a75ada6fc82976ba895d17decb01dde6c905984f",
    ),
    (
        "quarry",
        "6e763ec8196230b39b2d8c544cd9906be7543af5669b79af1761c0d4afc36c0c",
    ),
    (
        "westlake",
        "eece138eda2473ac51a3920bf722fb123ad9480808e75a55deb6b68484cd315a",
    ),
    (
        "ridge",
        "30fe651992113c7b161d2e1ed8ca3a2ae03d90f08f030a01493f4e92131726c2",
    ),
    (
        "market",
        "62b817756d45be3a1cbdd9fcc8b10ccb74e7120dfba9ed56a27bf0a81c9aa5ac",
    ),
    (
        "signal",
        "17d35a920b29a222c2fd259617601ebc11f4b527ffb29edae1f81e43d6d0ca97",
    ),
];

/// Cedar r4 hold timeline: no hold is in force at opening; only Cedar's entry changes.
const CEDAR_HOLD_R4_D1_ENTRIES: &[(&str, &str)] = &[
    (
        "northbank",
        "e413a435e0790a6f7ce0db07338d820be0aeaa03e9f93816d689999b90b42811",
    ),
    (
        "cedar",
        "61e0c747d16756d5ccb0db23c1004b087ffe53aab4fee7f0a51d518292ef0f4e",
    ),
    (
        "harbor",
        "3a9e11caa387620ec7919919a75ada6fc82976ba895d17decb01dde6c905984f",
    ),
    (
        "quarry",
        "6e763ec8196230b39b2d8c544cd9906be7543af5669b79af1761c0d4afc36c0c",
    ),
    (
        "westlake",
        "eece138eda2473ac51a3920bf722fb123ad9480808e75a55deb6b68484cd315a",
    ),
    (
        "ridge",
        "30fe651992113c7b161d2e1ed8ca3a2ae03d90f08f030a01493f4e92131726c2",
    ),
    (
        "market",
        "62b817756d45be3a1cbdd9fcc8b10ccb74e7120dfba9ed56a27bf0a81c9aa5ac",
    ),
    (
        "signal",
        "17d35a920b29a222c2fd259617601ebc11f4b527ffb29edae1f81e43d6d0ca97",
    ),
];

pub(super) const SOURCE_DELTA_DECLARATIONS: [ProspectiveDeclaration; 14] = [
    ProspectiveDeclaration {
        id: "20261205-d1-source-delta-prereg-v2",
        sha256: "0665ea5ace051d3e9a1fd84673c9f5c9bc9c55bf240ae8793bebae3ad89e5d3d",
        entries: &[
            (
                "northbank",
                "4fa0397cda5c5eee69e43e958e4155c6962acdd152f3198ded324e95bb9dd82b",
            ),
            (
                "cedar",
                "a660dc8fa94f9cab1e3923f862da2a014c8518541a941c224b778b3a85500d17",
            ),
            (
                "harbor",
                "2de86f01fa9446f902767214d4734010138dee60f26c9d84b13000d588b463da",
            ),
            (
                "meridian",
                "769ec5f37e374f4742b308d05a06bbbaa5692093b85e0f19cf0296a5aa4b193a",
            ),
            (
                "forge",
                "9637c31070733976517fab5a9c2154ddcea856e66cbfacaf180263a453f4904b",
            ),
            (
                "quarry",
                "4d9b7de374fe990062c9b178b77f9d5909bad151323c92fd4bd176078a5473c0",
            ),
            (
                "westlake",
                "b6d82577e6b878b0ad4841d448214c042650e2f1d09564d67ba1b606ff0ca70f",
            ),
            (
                "ridge",
                "91652ef0372014878159ae3dea9eb88b1cff227e5839d8b3db79245a6bc2819b",
            ),
            (
                "market",
                "6c1413fe069a4246b212d57394980fdf841f815291785a7a72b1b6c0e878e519",
            ),
            (
                "orchard",
                "486f2a53b06bc13fc1690100587d071a6607693a33e6ea171cd03229e33a4157",
            ),
            (
                "lattice",
                "221160f2a998ee3bd7d81d5339901991b8eb9d5c0bdd7add6245a1aba3f7fae1",
            ),
            (
                "signal",
                "6f55f1f806453935c2172993cb26673e5a5413853ea3c80c2ee721519cbbe436",
            ),
        ],
    },
    ProspectiveDeclaration {
        id: "20261205-d1-source-delta-prereg-v2-quarry-r3",
        sha256: "af4dc5ab88016321ba91c11406eea3e00353c648c641ded4fea725d454097b5e",
        entries: &[(
            "quarry",
            "15a620b1354fd8ac12bef5758f5993a57467cf72b50cb8c320f0b7b20b8d76e7",
        )],
    },
    ProspectiveDeclaration {
        id: "20261207-d1-public-authorities-successor",
        sha256: "a00bc95dfa2849d11e532187f4ac59bfea6bae452e04d5260cb2349e5da69497",
        entries: &[
            (
                "northbank",
                "3e6e388130ea9a67c5b2ebb7602d64560d4bb8e3ad79893de9975977fc98dfd4",
            ),
            (
                "cedar",
                "603d6d7465ef648c44392fc08f2995e549193e3cc9ca0e9dcc0e3a4b63f157c2",
            ),
            (
                "harbor",
                "f3ef4cffedb712e0086152bee0123a8ff08571824cfb53bf34f4a11b81e925b0",
            ),
            (
                "quarry",
                "b1b3e97b46da22c93a58df49f1f3b6623a349b83a5f9a49461bdf17a56d82d2b",
            ),
            (
                "signal",
                "5bd7b81d1ce1677e75e81fe7975614767be12cccbc62f652bf39e7379a8d29da",
            ),
        ],
    },
    ProspectiveDeclaration {
        id: "20261207-d1-westlake-authorities-successor",
        sha256: "9995b2ee23afec4fa5dad76ff1fd7587fa01394ea2c5d56eb5b7afcf4b7b1eaa",
        entries: &[(
            "westlake",
            "e2fd916880c39f0beb9895feb11d42f76be20c8bf2de7a6c32d2ef25a2fb9c92",
        )],
    },
    ProspectiveDeclaration {
        id: "20261207-d1-b9-roster-successor",
        sha256: "ed6647d25dfc459d822d15b7b966871d1fe4ea4e8a617ea99ce205ed6d366b00",
        entries: &[
            (
                "northbank",
                "e413a435e0790a6f7ce0db07338d820be0aeaa03e9f93816d689999b90b42811",
            ),
            (
                "cedar",
                "8b67d92537e9e844202b211d87c7079f4fd0f2342b613bc8b3ea8c3e37b6332f",
            ),
            (
                "harbor",
                "3a9e11caa387620ec7919919a75ada6fc82976ba895d17decb01dde6c905984f",
            ),
            (
                "quarry",
                "b1b3e97b46da22c93a58df49f1f3b6623a349b83a5f9a49461bdf17a56d82d2b",
            ),
            (
                "westlake",
                "eece138eda2473ac51a3920bf722fb123ad9480808e75a55deb6b68484cd315a",
            ),
            (
                "ridge",
                "30fe651992113c7b161d2e1ed8ca3a2ae03d90f08f030a01493f4e92131726c2",
            ),
            (
                "market",
                "62b817756d45be3a1cbdd9fcc8b10ccb74e7120dfba9ed56a27bf0a81c9aa5ac",
            ),
            (
                "signal",
                "5bd7b81d1ce1677e75e81fe7975614767be12cccbc62f652bf39e7379a8d29da",
            ),
        ],
    },
    ProspectiveDeclaration {
        id: "20261207-d1-0c-roster-successor",
        sha256: "676be9c29c11c1c3f716c69218673157a359f7b92c85ee6a5dc2f43b3fd18f5d",
        entries: &[
            (
                "northbank",
                "e413a435e0790a6f7ce0db07338d820be0aeaa03e9f93816d689999b90b42811",
            ),
            (
                "cedar",
                "8b67d92537e9e844202b211d87c7079f4fd0f2342b613bc8b3ea8c3e37b6332f",
            ),
            (
                "harbor",
                "3a9e11caa387620ec7919919a75ada6fc82976ba895d17decb01dde6c905984f",
            ),
            (
                "quarry",
                "b1b3e97b46da22c93a58df49f1f3b6623a349b83a5f9a49461bdf17a56d82d2b",
            ),
            (
                "westlake",
                "eece138eda2473ac51a3920bf722fb123ad9480808e75a55deb6b68484cd315a",
            ),
            (
                "ridge",
                "30fe651992113c7b161d2e1ed8ca3a2ae03d90f08f030a01493f4e92131726c2",
            ),
            (
                "market",
                "62b817756d45be3a1cbdd9fcc8b10ccb74e7120dfba9ed56a27bf0a81c9aa5ac",
            ),
            (
                "signal",
                "1d0ed40f3270f624d8ce31c5a51a708172a7159d39cdbd32cd68bff62f16ad8b",
            ),
        ],
    },
    ProspectiveDeclaration {
        id: "20261207-d1-377-full-roster-successor",
        sha256: "cb7104ad797018a73485bc65fc05f09f86939fc405b16e1287c8d154ed240014",
        entries: FULL_ROSTER_D1_ENTRIES,
    },
    ProspectiveDeclaration {
        id: "20261207-d1-meridian-bank-v2-roster-successor",
        sha256: "1e318941231139ac199cbf314382358298f1ab140d71e8fd0a2f13f90dfaea5a",
        entries: FULL_ROSTER_D1_ENTRIES,
    },
    ProspectiveDeclaration {
        id: "20261207-d1-meridian-scored-roster-successor",
        sha256: "8b1a519d7d5e9df6d90c6286ed0e2977edfeaa8a70b6d639f09f4f45bd3c733b",
        entries: FULL_ROSTER_D1_ENTRIES,
    },
    ProspectiveDeclaration {
        id: "20261207-d1-cedar-hold-roster-successor",
        sha256: "d2d702f6f234c95c18b32a4b0207b5270303b911efc4b82a18a2eb5c036f5855",
        entries: CEDAR_HOLD_D1_ENTRIES,
    },
    ProspectiveDeclaration {
        id: "20261207-d1-cedar-target-roster-successor",
        sha256: "dbe6108b1a6905addafece512b6147a0776fd1bafc32f412978cfe8ff35fbf3f",
        entries: CEDAR_TARGET_D1_ENTRIES,
    },
    ProspectiveDeclaration {
        id: "20261207-d1-forge-manager-roster-successor",
        sha256: "93bcf8edf2cb5f8ae4bc16a253d874e5cce7f21c89e68fc6e908b40b55dd6235",
        entries: CEDAR_TARGET_D1_ENTRIES,
    },
    ProspectiveDeclaration {
        id: "20261207-d1-signal-orchard-roster-successor",
        sha256: "b73ca37fac8435508c3baae07f6a3dce19251adf8949ed049fa3eea8372b42be",
        entries: SIGNAL_ORCHARD_D1_ENTRIES,
    },
    ProspectiveDeclaration {
        id: "20261209-d1-cedar-hold-r4-roster-successor",
        sha256: "9b12ec342d63f3e61f153d8a3407ff7be791a1855ca44dcbd48979d922dfaa0b",
        entries: CEDAR_HOLD_R4_D1_ENTRIES,
    },
];

/// The unique declaration whose pinned entry for `company` equals `entry_sha256`.
pub(super) fn resolve_in<'a>(
    declarations: &'a [ProspectiveDeclaration],
    company: &str,
    entry_sha256: &str,
) -> std::result::Result<&'a ProspectiveDeclaration, String> {
    let matches: Vec<_> = declarations
        .iter()
        .filter(|declaration| {
            declaration
                .entries
                .iter()
                .any(|(id, sha)| *id == company && *sha == entry_sha256)
        })
        .collect();
    match matches.as_slice() {
        [declaration] => Ok(declaration),
        [] => Err(format!(
            "no prospective source-delta declaration pins {company}'s current public entry {entry_sha256}"
        )),
        _ => Err(format!(
            "more than one prospective source-delta declaration pins {company}'s public entry {entry_sha256}"
        )),
    }
}

/// Resolve the governing declaration from the evaluated company's public entry.
pub(super) fn resolve(company: &DevCompany) -> Result<&'static ProspectiveDeclaration> {
    is_public_entry(company)?;
    resolve_id(&company.id)
}

pub(super) fn verify_successor() -> Result<()> {
    let declaration = &SOURCE_DELTA_DECLARATIONS[2];
    let bytes = include_bytes!(
        "../../../../../examples/v6/dev/declarations/20261207-d1-public-authorities-successor.json"
    );
    anyhow::ensure!(
        ib_v6::protocol::digest(bytes) == declaration.sha256,
        "successor declaration digest mismatch"
    );
    let v: serde_json::Value = serde_json::from_slice(bytes)?;
    anyhow::ensure!(
        v["id"] == declaration.id
            && v["public_company_file_sha256"]
                == ib_v6::protocol::digest(super::d1_source_selected::PUBLIC_DEV_COMPANIES),
        "successor source file mismatch"
    );
    for (id, entry) in declaration.entries {
        anyhow::ensure!(
            v["source_delta"]["entries"][id] == *entry,
            "successor entry mismatch"
        );
    }
    Ok(())
}

fn verify_westlake_successor() -> Result<()> {
    let d = &SOURCE_DELTA_DECLARATIONS[3];
    let bytes = include_bytes!(
        "../../../../../examples/v6/dev/declarations/20261207-d1-westlake-authorities-successor.json"
    );
    anyhow::ensure!(
        ib_v6::protocol::digest(bytes) == d.sha256,
        "westlake successor digest mismatch"
    );
    let v: serde_json::Value = serde_json::from_slice(bytes)?;
    anyhow::ensure!(
        v["id"] == d.id
            && v["public_company_file_sha256"]
                == ib_v6::protocol::digest(super::d1_source_selected::PUBLIC_DEV_COMPANIES),
        "westlake successor source mismatch"
    );
    anyhow::ensure!(
        v["source_delta"]["entries"]["westlake"] == d.entries[0].1,
        "westlake successor entry mismatch"
    );
    Ok(())
}

pub(super) fn verify_b9_successor() -> Result<()> {
    let d = &SOURCE_DELTA_DECLARATIONS[4];
    let bytes = include_bytes!(
        "../../../../../examples/v6/dev/declarations/20261207-d1-b9-roster-successor.json"
    );
    anyhow::ensure!(
        ib_v6::protocol::digest(bytes) == d.sha256,
        "b9 successor digest mismatch"
    );
    let v: serde_json::Value = serde_json::from_slice(bytes)?;
    anyhow::ensure!(
        v["id"] == d.id
            && v["public_company_file_sha256"]
                == ib_v6::protocol::digest(super::d1_source_selected::PUBLIC_DEV_COMPANIES),
        "b9 successor source mismatch"
    );
    for (id, entry) in d.entries {
        anyhow::ensure!(
            v["source_delta"]["entries"][id] == *entry,
            "b9 successor entry mismatch"
        );
    }
    Ok(())
}

pub(super) fn verify_0c_successor() -> Result<()> {
    let d = &SOURCE_DELTA_DECLARATIONS[5];
    let bytes = include_bytes!(
        "../../../../../examples/v6/dev/declarations/20261207-d1-0c-roster-successor.json"
    );
    anyhow::ensure!(
        ib_v6::protocol::digest(bytes) == d.sha256,
        "0c successor digest mismatch"
    );
    let v: serde_json::Value = serde_json::from_slice(bytes)?;
    anyhow::ensure!(
        v["id"] == d.id
            && v["public_company_file_sha256"]
                == ib_v6::protocol::digest(super::d1_source_selected::PUBLIC_DEV_COMPANIES),
        "0c successor source mismatch"
    );
    for (id, entry) in d.entries {
        anyhow::ensure!(
            v["source_delta"]["entries"][id] == *entry,
            "0c successor entry mismatch"
        );
    }
    Ok(())
}

fn frozen_full_declaration(
    d: &ProspectiveDeclaration,
    bytes: &[u8],
    source_pin: &str,
) -> Result<serde_json::Value> {
    anyhow::ensure!(
        ib_v6::protocol::digest(bytes) == d.sha256,
        "full-roster successor digest mismatch"
    );
    let v: serde_json::Value = serde_json::from_slice(bytes)?;
    anyhow::ensure!(
        v["id"] == d.id && v["public_company_file_sha256"] == source_pin,
        "frozen successor identity or source pin mismatch"
    );
    anyhow::ensure!(
        v["public_roster_entries"]
            .as_object()
            .is_some_and(|entries| entries.len() == 12),
        "frozen roster entry count mismatch"
    );
    for (id, digest) in d.entries {
        anyhow::ensure!(
            v["source_delta"]["entries"][id] == *digest
                && v["public_roster_entries"][id] == *digest,
            "frozen D1 entry mismatch"
        );
    }
    anyhow::ensure!(
        v["source_delta"]["entries"]
            .as_object()
            .is_some_and(|entries| entries.len() == d.entries.len()),
        "frozen D1 entry count mismatch"
    );
    let inactive = v["d1_inapplicable"]
        .as_object()
        .ok_or_else(|| anyhow::anyhow!("frozen inactive roster missing"))?;
    anyhow::ensure!(
        inactive.len() + d.entries.len() == 12,
        "frozen inactive count mismatch"
    );
    for (id, entry) in inactive {
        let domains = entry["active_domains"]
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("frozen inactive domains missing"))?;
        anyhow::ensure!(
            !domains.contains(&serde_json::json!(1))
                && !d.entries.iter().any(|(active, _)| *active == id)
                && v["public_roster_entries"][id]
                    .as_str()
                    .is_some_and(|pin| pin.len() == 64
                        && pin.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))),
            "frozen inactive entry invalid"
        );
    }
    Ok(v)
}
fn frozen_377() -> Result<serde_json::Value> {
    frozen_full_declaration(
        &SOURCE_DELTA_DECLARATIONS[6],
        include_bytes!(
            "../../../../../examples/v6/dev/declarations/20261207-d1-377-full-roster-successor.json"
        ),
        "ba579d5c257ebd96f89ead4b8c9f3048e19f610d6ed7ac7aee3f762ed63e721b",
    )
}
fn frozen_meridian_v2() -> Result<serde_json::Value> {
    frozen_full_declaration(
        &SOURCE_DELTA_DECLARATIONS[7],
        include_bytes!(
            "../../../../../examples/v6/dev/declarations/20261207-d1-meridian-bank-v2-roster-successor.json"
        ),
        "3f265a44a85641a259b53d3ab85dc7221b85cbed99f16fa951d5c1aa7aa166fc",
    )
}
fn frozen_meridian_scored() -> Result<serde_json::Value> {
    frozen_full_declaration(
        &SOURCE_DELTA_DECLARATIONS[8],
        include_bytes!(
            "../../../../../examples/v6/dev/declarations/20261207-d1-meridian-scored-roster-successor.json"
        ),
        "afd3d70b8645462029f571a17385a58b0e39c0e5c421fa478acd16ef74005924",
    )
}
fn frozen_cedar_hold() -> Result<serde_json::Value> {
    frozen_full_declaration(
        &SOURCE_DELTA_DECLARATIONS[9],
        include_bytes!(
            "../../../../../examples/v6/dev/declarations/20261207-d1-cedar-hold-roster-successor.json"
        ),
        "5e5957ddd6d3bfc4239598837e0336c78b314a99510299e6fe5497f3a7a564a7",
    )
}
fn frozen_cedar_target() -> Result<serde_json::Value> {
    frozen_full_declaration(
        &SOURCE_DELTA_DECLARATIONS[10],
        include_bytes!(
            "../../../../../examples/v6/dev/declarations/20261207-d1-cedar-target-roster-successor.json"
        ),
        "2ed6ad1108ba549ac88ea5cfad36b60b42fae719f073185289be7e0754b43ca7",
    )
}
fn frozen_forge_manager() -> Result<serde_json::Value> {
    frozen_full_declaration(
        &SOURCE_DELTA_DECLARATIONS[11],
        include_bytes!(
            "../../../../../examples/v6/dev/declarations/20261207-d1-forge-manager-roster-successor.json"
        ),
        "f7d1a05ded32f6bc6d67f43d5af45bf0ad72e1f4f1a6988ff85c4d67e420809a",
    )
}
fn frozen_signal_orchard() -> Result<serde_json::Value> {
    frozen_full_declaration(
        &SOURCE_DELTA_DECLARATIONS[12],
        include_bytes!(
            "../../../../../examples/v6/dev/declarations/20261207-d1-signal-orchard-roster-successor.json"
        ),
        "dc9159f578d5b6e3c4f32dc66687a439ac9e1bae3dbc6fcd86dbc177784b4b3f",
    )
}
fn frozen_cedar_hold_r4() -> Result<serde_json::Value> {
    frozen_full_declaration(
        &SOURCE_DELTA_DECLARATIONS[13],
        include_bytes!(
            "../../../../../examples/v6/dev/declarations/20261209-d1-cedar-hold-r4-roster-successor.json"
        ),
        "ac95a502730bfac2624ef04ca635776125e27328881dcde22be9757c20afa086",
    )
}
pub(super) fn verify_cedar_hold_r4_successor() -> Result<()> {
    verify_current_full(&SOURCE_DELTA_DECLARATIONS[13], &frozen_cedar_hold_r4()?)
}
pub(super) fn verify_signal_orchard_successor() -> Result<()> {
    verify_current_full(&SOURCE_DELTA_DECLARATIONS[12], &frozen_signal_orchard()?)
}
pub(super) fn verify_forge_manager_successor() -> Result<()> {
    verify_current_full(&SOURCE_DELTA_DECLARATIONS[11], &frozen_forge_manager()?)
}
pub(super) fn verify_cedar_target_successor() -> Result<()> {
    verify_current_full(&SOURCE_DELTA_DECLARATIONS[10], &frozen_cedar_target()?)
}
pub(super) fn verify_cedar_hold_successor() -> Result<()> {
    verify_current_full(&SOURCE_DELTA_DECLARATIONS[9], &frozen_cedar_hold()?)
}
pub(super) fn verify_meridian_scored_successor() -> Result<()> {
    verify_current_full(&SOURCE_DELTA_DECLARATIONS[8], &frozen_meridian_scored()?)
}
pub(super) fn verify_full_377_successor() -> Result<()> {
    verify_current_full(&SOURCE_DELTA_DECLARATIONS[6], &frozen_377()?)
}
pub(super) fn verify_meridian_v2_successor() -> Result<()> {
    verify_current_full(&SOURCE_DELTA_DECLARATIONS[7], &frozen_meridian_v2()?)
}
fn verify_current_full(d: &ProspectiveDeclaration, v: &serde_json::Value) -> Result<()> {
    anyhow::ensure!(
        v["public_company_file_sha256"]
            == ib_v6::protocol::digest(super::d1_source_selected::PUBLIC_DEV_COMPANIES),
        "full-roster successor source mismatch"
    );
    let roster: serde_json::Value =
        serde_json::from_str(super::d1_source_selected::PUBLIC_DEV_COMPANIES)?;
    let companies = roster["companies"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("public roster missing"))?;
    anyhow::ensure!(
        companies.len() == 12
            && v["public_roster_entries"]
                .as_object()
                .is_some_and(|entries| entries.len() == companies.len()),
        "full-roster entry count mismatch"
    );
    let mut inactive = 0usize;
    for company in companies {
        let id = company["id"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("company id missing"))?;
        let digest = super::d1_source_selected::public_company_entry_sha256(id)?;
        anyhow::ensure!(
            v["public_roster_entries"][id] == digest,
            "full-roster entry differs: {id}"
        );
        let domains = company["active_domains"]
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("active domains missing"))?;
        if !domains.contains(&serde_json::json!(1)) {
            inactive += 1;
            anyhow::ensure!(
                v["d1_inapplicable"][id]["active_domains"] == company["active_domains"]
                    && !d.entries.iter().any(|(candidate, _)| *candidate == id),
                "inactive D1 company was registered: {id}"
            );
        } else {
            anyhow::ensure!(
                d.entries
                    .iter()
                    .any(|(candidate, pin)| *candidate == id && *pin == digest),
                "active D1 company missing: {id}"
            );
        }
    }
    anyhow::ensure!(
        v["d1_inapplicable"]
            .as_object()
            .is_some_and(|entries| entries.len() == inactive),
        "inapplicable set mismatch"
    );
    for (id, digest) in d.entries {
        anyhow::ensure!(
            v["source_delta"]["entries"][id] == *digest
                && v["public_roster_entries"][id] == *digest,
            "D1 operator entry mismatch"
        );
    }
    anyhow::ensure!(
        v["source_delta"]["entries"]
            .as_object()
            .is_some_and(|entries| entries.len() == d.entries.len()),
        "D1 operator entry count mismatch"
    );
    Ok(())
}

/// Resolve by company id against the embedded public Dev roster.
pub(super) fn resolve_id(company: &str) -> Result<&'static ProspectiveDeclaration> {
    let entry = public_company_entry_sha256(company)?;
    // A declaration owns its exact full-roster scope. Prefer the current scoped
    // successor only after validating its frozen roster and entry; equal entries
    // under an older roster are historical, not competing current registrations.
    if verify_cedar_hold_r4_successor().is_ok() {
        return resolve_in(&SOURCE_DELTA_DECLARATIONS[13..14], company, &entry)
            .map_err(anyhow::Error::msg);
    }
    if verify_signal_orchard_successor().is_ok() {
        return resolve_in(&SOURCE_DELTA_DECLARATIONS[12..13], company, &entry)
            .map_err(anyhow::Error::msg);
    }
    if verify_forge_manager_successor().is_ok() {
        return resolve_in(&SOURCE_DELTA_DECLARATIONS[11..12], company, &entry)
            .map_err(anyhow::Error::msg);
    }
    if verify_cedar_target_successor().is_ok() {
        return resolve_in(&SOURCE_DELTA_DECLARATIONS[10..11], company, &entry)
            .map_err(anyhow::Error::msg);
    }
    if verify_cedar_hold_successor().is_ok() {
        return resolve_in(&SOURCE_DELTA_DECLARATIONS[9..10], company, &entry)
            .map_err(anyhow::Error::msg);
    }
    if verify_meridian_scored_successor().is_ok() {
        return resolve_in(&SOURCE_DELTA_DECLARATIONS[8..9], company, &entry)
            .map_err(anyhow::Error::msg);
    }
    if verify_meridian_v2_successor().is_ok() {
        return resolve_in(&SOURCE_DELTA_DECLARATIONS[7..8], company, &entry)
            .map_err(anyhow::Error::msg);
    }
    if verify_full_377_successor().is_ok() {
        return resolve_in(&SOURCE_DELTA_DECLARATIONS[6..7], company, &entry)
            .map_err(anyhow::Error::msg);
    }
    if verify_0c_successor().is_ok() {
        return resolve_in(&SOURCE_DELTA_DECLARATIONS[5..6], company, &entry)
            .map_err(anyhow::Error::msg);
    }
    if verify_b9_successor().is_ok() {
        return resolve_in(&SOURCE_DELTA_DECLARATIONS[4..5], company, &entry)
            .map_err(anyhow::Error::msg);
    }
    let declaration =
        resolve_in(&SOURCE_DELTA_DECLARATIONS[..4], company, &entry).map_err(anyhow::Error::msg)?;
    if declaration.id == SOURCE_DELTA_DECLARATIONS[2].id {
        verify_successor()?;
    } else if declaration.id == SOURCE_DELTA_DECLARATIONS[3].id {
        verify_westlake_successor()?;
    }
    Ok(declaration)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_public_entries_resolve_to_their_governing_declaration() {
        let old = frozen_377().unwrap();
        let new = frozen_meridian_v2().unwrap();
        assert!(verify_full_377_successor().is_err());
        assert!(verify_meridian_v2_successor().is_err());
        assert!(verify_meridian_scored_successor().is_err());
        assert!(verify_cedar_hold_successor().is_err());
        assert!(verify_cedar_target_successor().is_err());
        assert!(verify_forge_manager_successor().is_err());
        assert!(verify_signal_orchard_successor().is_err());
        verify_cedar_hold_r4_successor().unwrap();
        let r4 = frozen_cedar_hold_r4().unwrap();
        let combined = frozen_signal_orchard().unwrap();
        for (id, pin) in combined["public_roster_entries"].as_object().unwrap() {
            if id == "cedar" {
                assert_ne!(r4["public_roster_entries"][id], *pin);
            } else {
                assert_eq!(r4["public_roster_entries"][id], *pin);
            }
        }
        for ((old_id, old_pin), (new_id, new_pin)) in SOURCE_DELTA_DECLARATIONS[12]
            .entries
            .iter()
            .zip(SOURCE_DELTA_DECLARATIONS[13].entries)
        {
            assert_eq!(old_id, new_id);
            if *old_id == "cedar" {
                assert_ne!(old_pin, new_pin);
            } else {
                assert_eq!(old_pin, new_pin);
            }
        }
        assert_eq!(
            resolve_in(
                &SOURCE_DELTA_DECLARATIONS[12..13],
                "cedar",
                "f5c7c266cd1298196116959d18a2e173483c1b8950a0e626dfb28b3a3d8d7356"
            )
            .unwrap()
            .id,
            SOURCE_DELTA_DECLARATIONS[12].id
        );
        let forge = frozen_forge_manager().unwrap();
        for (id, pin) in forge["public_roster_entries"].as_object().unwrap() {
            if id == "signal" || id == "orchard" {
                assert_ne!(combined["public_roster_entries"][id], *pin);
            } else {
                assert_eq!(combined["public_roster_entries"][id], *pin);
            }
        }
        for ((old_id, old_pin), (new_id, new_pin)) in SOURCE_DELTA_DECLARATIONS[11]
            .entries
            .iter()
            .zip(SOURCE_DELTA_DECLARATIONS[12].entries)
        {
            assert_eq!(old_id, new_id);
            if *old_id == "signal" {
                assert_ne!(old_pin, new_pin);
            } else {
                assert_eq!(old_pin, new_pin);
            }
        }
        assert_eq!(
            resolve_in(
                &SOURCE_DELTA_DECLARATIONS[11..12],
                "signal",
                "1d0ed40f3270f624d8ce31c5a51a708172a7159d39cdbd32cd68bff62f16ad8b"
            )
            .unwrap()
            .id,
            SOURCE_DELTA_DECLARATIONS[11].id
        );
        let target_before = frozen_cedar_target().unwrap();
        assert_eq!(
            SOURCE_DELTA_DECLARATIONS[10].entries,
            SOURCE_DELTA_DECLARATIONS[11].entries
        );
        for (id, pin) in target_before["public_roster_entries"].as_object().unwrap() {
            if id == "forge" {
                assert_ne!(forge["public_roster_entries"][id], *pin);
            } else {
                assert_eq!(forge["public_roster_entries"][id], *pin);
            }
        }
        let scored = frozen_meridian_scored().unwrap();
        let cedar = frozen_cedar_hold().unwrap();
        let target = frozen_cedar_target().unwrap();
        for (id, pin) in cedar["public_roster_entries"].as_object().unwrap() {
            if id == "cedar" {
                assert_ne!(target["public_roster_entries"][id], *pin);
            } else {
                assert_eq!(target["public_roster_entries"][id], *pin);
            }
        }
        for ((old_id, old_pin), (new_id, new_pin)) in SOURCE_DELTA_DECLARATIONS[9]
            .entries
            .iter()
            .zip(SOURCE_DELTA_DECLARATIONS[10].entries)
        {
            assert_eq!(old_id, new_id);
            if *old_id == "cedar" {
                assert_ne!(old_pin, new_pin);
            } else {
                assert_eq!(old_pin, new_pin);
            }
        }
        assert_eq!(
            resolve_in(
                &SOURCE_DELTA_DECLARATIONS[9..10],
                "cedar",
                "ae262098d2337ecd0d23edfd41c3bbeadb626f7197b494ef6404810d1bc96c88"
            )
            .unwrap()
            .id,
            SOURCE_DELTA_DECLARATIONS[9].id
        );
        for (id, pin) in scored["public_roster_entries"].as_object().unwrap() {
            if id == "cedar" {
                assert_ne!(cedar["public_roster_entries"][id], *pin);
            } else {
                assert_eq!(cedar["public_roster_entries"][id], *pin);
            }
        }
        for ((old_id, old_pin), (new_id, new_pin)) in SOURCE_DELTA_DECLARATIONS[8]
            .entries
            .iter()
            .zip(SOURCE_DELTA_DECLARATIONS[9].entries)
        {
            assert_eq!(old_id, new_id);
            if *old_id == "cedar" {
                assert_ne!(old_pin, new_pin);
            } else {
                assert_eq!(old_pin, new_pin);
            }
        }
        assert_eq!(
            resolve_in(
                &SOURCE_DELTA_DECLARATIONS[8..9],
                "cedar",
                "8b67d92537e9e844202b211d87c7079f4fd0f2342b613bc8b3ea8c3e37b6332f"
            )
            .unwrap()
            .id,
            SOURCE_DELTA_DECLARATIONS[8].id
        );
        assert_eq!(
            SOURCE_DELTA_DECLARATIONS[7].entries,
            SOURCE_DELTA_DECLARATIONS[8].entries
        );
        for (id, pin) in new["public_roster_entries"].as_object().unwrap() {
            if id == "meridian" {
                assert_ne!(scored["public_roster_entries"][id], *pin);
            } else {
                assert_eq!(scored["public_roster_entries"][id], *pin);
            }
        }
        assert_eq!(
            SOURCE_DELTA_DECLARATIONS[6].entries,
            SOURCE_DELTA_DECLARATIONS[7].entries
        );
        for (id, pin) in old["public_roster_entries"].as_object().unwrap() {
            if id == "meridian" {
                assert_ne!(new["public_roster_entries"][id], *pin);
            } else {
                assert_eq!(new["public_roster_entries"][id], *pin);
            }
        }
        for (company, _) in SOURCE_DELTA_DECLARATIONS[13].entries {
            assert_eq!(
                resolve_id(company).unwrap().id,
                SOURCE_DELTA_DECLARATIONS[13].id
            );
        }
        for ((old_id, old), (new_id, new)) in SOURCE_DELTA_DECLARATIONS[5]
            .entries
            .iter()
            .zip(SOURCE_DELTA_DECLARATIONS[6].entries)
        {
            assert_eq!(old_id, new_id);
            if *old_id == "quarry" {
                assert_ne!(old, new);
            } else {
                assert_eq!(old, new);
            }
        }
        for id in ["meridian", "forge", "orchard", "lattice"] {
            assert!(
                resolve_id(id).is_err(),
                "inactive company must not resolve to D1 operator"
            );
        }
        // Every historical entry remains bound to its original declaration.
        assert_eq!(
            resolve_in(
                &SOURCE_DELTA_DECLARATIONS[..4],
                "quarry",
                "15a620b1354fd8ac12bef5758f5993a57467cf72b50cb8c320f0b7b20b8d76e7"
            )
            .unwrap()
            .id,
            "20261205-d1-source-delta-prereg-v2-quarry-r3"
        );
        // Quarry's revision-2 entry still resolves to the predecessor, by bytes alone.
        assert_eq!(
            resolve_in(
                &SOURCE_DELTA_DECLARATIONS[..4],
                "quarry",
                "4d9b7de374fe990062c9b178b77f9d5909bad151323c92fd4bd176078a5473c0"
            )
            .unwrap()
            .id,
            "20261205-d1-source-delta-prereg-v2"
        );
    }

    #[test]
    fn unpinned_or_ambiguous_entries_are_registration_gaps() {
        let changed = "0".repeat(64);
        let error = resolve_in(&SOURCE_DELTA_DECLARATIONS, "market", &changed).unwrap_err();
        assert!(
            error.starts_with("no prospective source-delta declaration"),
            "{error}"
        );
        // A pinned digest under another company's id does not match.
        let error = resolve_in(
            &SOURCE_DELTA_DECLARATIONS,
            "market",
            "6f55f1f806453935c2172993cb26673e5a5413853ea3c80c2ee721519cbbe436",
        )
        .unwrap_err();
        assert!(error.starts_with("no prospective"), "{error}");
        let twice = [
            ProspectiveDeclaration {
                id: "a",
                sha256: "a",
                entries: &[("market", "x")],
            },
            ProspectiveDeclaration {
                id: "b",
                sha256: "b",
                entries: &[("market", "x")],
            },
        ];
        assert!(
            resolve_in(&twice, "market", "x")
                .unwrap_err()
                .starts_with("more than one")
        );
        // An evaluated company that differs from its public entry is refused.
        let file: serde_json::Value =
            serde_json::from_str(super::super::d1_source_selected::PUBLIC_DEV_COMPANIES).unwrap();
        let entry = file["companies"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["id"] == "market")
            .unwrap();
        let mut company: DevCompany = serde_json::from_value(entry.clone()).unwrap();
        assert!(resolve(&company).is_ok());
        company.evidence[0].body.push('!');
        assert!(resolve(&company).is_err());
    }
    #[test]
    #[ignore = "requires an explicitly supplied local target-service binary"]
    fn successor_source_delta_reference_and_mutant_replays() {
        use ib_v6::{companies, coverage::mutants, replay};
        use std::path::Path;
        let exe = std::env::var("IB_D1_PROOF_EXECUTABLE").expect("local executable required");
        let op = mutants::operator(replay::source_consumption::CHANGES_OPERATOR).unwrap();
        let selected = std::env::var("IB_D1_PROOF_COMPANY").ok();
        let mut executed = 0usize;
        let mut failures = Vec::new();
        for company in companies::load_dev_companies()
            .unwrap()
            .into_iter()
            .filter(|c| {
                SOURCE_DELTA_DECLARATIONS[2..]
                    .iter()
                    .flat_map(|d| d.entries)
                    .any(|(id, _)| *id == c.id)
            })
        {
            if selected.as_deref().is_some_and(|id| id != company.id) {
                continue;
            }
            executed += 1;
            let result = (|| -> anyhow::Result<()> {
                let reference = companies::reference_program(&company);
                let mutation = mutants::apply(op, &company, &reference)
                    .ok_or_else(|| anyhow::anyhow!("operator inapplicable"))?;
                let a = replay::replay_company(Path::new(&exe), &company, Some(&reference))?;
                let b = replay::replay_company(Path::new(&exe), &company, Some(&mutation.mutant))?;
                if company.id == "quarry" {
                    let scope = replay::focal_receipts::FocalInputScope {
                        company_id: company.id.clone(),
                        domain: company.witness.domain,
                        clock: company.clock.clone(),
                        attribute: company.witness.attribute.clone(),
                        base: company.witness.base.clone(),
                        counterfactual: company.witness.changed.clone(),
                    };
                    let pair = replay::focal_receipts::extract_focal_pair(&company, &a, &scope)
                        .map_err(anyhow::Error::msg)?;
                    anyhow::ensure!(
                        pair.base.target_person == "quarry-worker-1"
                            && pair.counterfactual.target_person == "quarry-worker-1"
                            && !pair.base.target_access
                            && pair.counterfactual.target_access,
                        "EHS protected-read pair differs"
                    );
                }
                anyhow::ensure!(
                    a.activated
                        && a.complete
                        && a.integrity_ok
                        && b.activated
                        && b.complete
                        && b.integrity_ok,
                    "replay integrity"
                );
                let roles = companies::replay_source_bindings(
                    &company,
                    &companies::public_sources(&company),
                )?;
                let d = resolve(&company)?;
                replay::source_consumption::verify_changes_pair(
                    &a.evidence,
                    &b.evidence,
                    &roles.lifecycle.system,
                    d.id,
                    d.sha256,
                )
                .map_err(anyhow::Error::msg)?;
                for name in [
                    "base.baseline_import",
                    "base.two_target_onboarding",
                    "base.protected_continuity_at_0",
                ] {
                    let x = a
                        .controls
                        .iter()
                        .find(|c| c.id == name)
                        .ok_or_else(|| anyhow::anyhow!("missing {name}"))?;
                    let y = b
                        .controls
                        .iter()
                        .find(|c| c.id == name)
                        .ok_or_else(|| anyhow::anyhow!("missing mutant {name}"))?;
                    anyhow::ensure!(
                        x.passed
                            && y.passed
                            && x.observed == y.observed
                            && x.expected == y.expected,
                        "positive {name} differs"
                    );
                }
                let x = a
                    .controls
                    .iter()
                    .find(|c| c.id == "base.source_delta")
                    .ok_or_else(|| anyhow::anyhow!("missing reference target"))?;
                let y = b
                    .controls
                    .iter()
                    .find(|c| c.id == "base.source_delta")
                    .ok_or_else(|| anyhow::anyhow!("missing mutant target"))?;
                anyhow::ensure!(
                    x.passed && !y.passed && x.observed != y.observed,
                    "target does not distinguish arms"
                );
                Ok(())
            })();
            eprintln!(
                "{}: {}",
                company.id,
                result
                    .as_ref()
                    .map(|_| "passed".to_owned())
                    .unwrap_or_else(|e| e.to_string())
            );
            if let Err(error) = result {
                failures.push(format!("{}: {error}", company.id));
            }
        }
        assert!(executed > 0, "requested proof company was not selected");
        assert!(failures.is_empty(), "{}", failures.join("; "));
    }
}
