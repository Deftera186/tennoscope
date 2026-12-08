mod common;

use common::recipes::{BRONCO_BARREL, BRONCO_BP, FORMA_BP, REVENANT_CHASSIS, REVENANT_CHASSIS_BP};
use serde_json::json;
use warframe_acquisition::{
    AcquisitionError, CatalogIndex, Holdings, InventoryJsonDecoder, MasteryLedger, SnapshotDecoder,
    mastery_rank,
};
use warframe_domain::Category;

fn complete_payload() -> Vec<u8> {
    br#"{
      "LastInventorySync":{"$date":{"$numberLong":"1753392000000"}},
      "Suits":[{"ItemType":"/Lotus/Powersuits/Excalibur/Excalibur"}],
      "LongGuns":[
        {"ItemType":"/Lotus/Weapons/Tenno/Rifle/Braton"},
        {"ItemType":"/Lotus/Weapons/Tenno/Rifle/Braton"}
      ],
      "Pistols":[],"Melee":[],
      "Sentinels":[{"ItemType":"/Lotus/Types/Sentinels/SentinelTypes/Carrier"}],
      "MiscItems":[
        {"ItemType":"/Lotus/Types/Items/MiscItems/ArgonCrystal","ItemCount":4},
        {"ItemType":"/Lotus/Types/Items/MiscItems/ZeroMarker","ItemCount":0},
        {"ItemType":"/Lotus/Types/Projections/LithA1Bronze","ItemCount":3}
      ],
      "Recipes":[{"ItemType":"/Lotus/Types/Recipes/Weapons/LexPrimeBlueprint","ItemCount":2}],
      "PendingRecipes":[{"ItemType":"/Lotus/Types/Recipes/Weapons/LexPrimeBlueprint","ItemCount":1}],
      "SentinelWeapons":[{"ItemType":"/Lotus/Types/Sentinels/SentinelWeapons/BurstLaser"}],
      "SpaceSuits":[],"SpaceMelee":[],"SpaceGuns":[],
      "KubrowPets":[],"OperatorAmps":[],"MechSuits":[],
      "XPInfo":[
        {"ItemType":"/Lotus/Powersuits/Excalibur/Excalibur","XP":900000},
        {"ItemType":"/Lotus/Types/Sentinels/SentinelWeapons/BurstLaser","XP":450000},
        {"ItemType":"/Lotus/Weapons/Tenno/Pistol/Lato","XP":450000}
      ]
    }"#.to_vec()
}

#[test]
fn complete_payload_becomes_one_coherent_aggregated_snapshot() {
    let snapshot = InventoryJsonDecoder::default()
        .decode(&complete_payload())
        .unwrap();
    let entries = snapshot.entries();

    assert_eq!(entries.len(), 8);
    let by_id = |id: &str| {
        entries
            .iter()
            .find(|entry| entry.item.id.as_str() == id)
            .unwrap()
    };

    let excalibur = by_id("/Lotus/Powersuits/Excalibur/Excalibur");
    assert_eq!(excalibur.item.name, "Excalibur");
    assert_eq!(excalibur.item.category, Category::Frame);
    assert_eq!(excalibur.quantity, 1);
    assert!(!excalibur.mastered);

    let braton = by_id("/Lotus/Weapons/Tenno/Rifle/Braton");
    assert_eq!(braton.quantity, 2);
    assert_eq!(braton.item.name, "Braton");
    assert_eq!(braton.item.category, Category::Weapon);

    let recipe = by_id("/Lotus/Types/Recipes/Weapons/LexPrimeBlueprint");
    assert_eq!(recipe.quantity, 1);
    assert_eq!(recipe.item.name, "Lex Prime Blueprint");
    assert_eq!(recipe.item.category, Category::PrimePart);

    let resource = by_id("/Lotus/Types/Items/MiscItems/ArgonCrystal");
    assert_eq!(resource.item.category, Category::Resource);

    let relic = by_id("/Lotus/Types/Projections/LithA1Bronze");
    assert_eq!(relic.item.category, Category::Relic);

    let lato = by_id("/Lotus/Weapons/Tenno/Pistol/Lato");
    assert_eq!(lato.quantity, 0);
    assert!(!lato.mastered);

    let sentinel_weapon = by_id("/Lotus/Types/Sentinels/SentinelWeapons/BurstLaser");
    assert_eq!(sentinel_weapon.item.category, Category::Weapon);
    assert!(!sentinel_weapon.mastered);
    assert!(
        entries
            .iter()
            .all(|entry| !entry.item.id.as_str().ends_with("ZeroMarker"))
    );
}

#[test]
fn ordinary_recipes_remain_blueprints_without_catalog_metadata() {
    let payload = br#"{
      "LastInventorySync":1,
      "Suits":[],"LongGuns":[],"Pistols":[],"Melee":[],"Sentinels":[],"MiscItems":[],
      "Recipes":[{"ItemType":"/Lotus/Types/Recipes/Components/FormaBlueprint","ItemCount":1}],
      "PendingRecipes":[],"SentinelWeapons":[],"SpaceSuits":[],"SpaceMelee":[],"SpaceGuns":[],
      "KubrowPets":[],"OperatorAmps":[],"MechSuits":[],"XPInfo":[]
    }"#;

    let snapshot = InventoryJsonDecoder::default().decode(payload).unwrap();

    assert_eq!(snapshot.entries()[0].item.category, Category::Blueprint);
}

#[test]
fn mastery_uses_category_specific_rank_thirty_thresholds() {
    let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
    payload["LongGuns"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"ItemType":"/Lotus/Gear/SectionClassifiedWeapon"}));
    payload["XPInfo"] = serde_json::json!([
        {"ItemType":"/Lotus/Weapons/Tenno/Rifle/AtThreshold","XP":450000},
        {"ItemType":"/Lotus/Weapons/Tenno/Rifle/BelowThreshold","XP":449999},
        {"ItemType":"/Lotus/Powersuits/AtThreshold/AtThreshold","XP":900000},
        {"ItemType":"/Lotus/Powersuits/BelowThreshold/BelowThreshold","XP":899999},
        {"ItemType":"/Lotus/Types/Sentinels/SentinelTypes/Carrier","XP":900000},
        {"ItemType":"/Lotus/Gear/SectionClassifiedWeapon","XP":450000}
    ]);
    let catalog = mastery_catalog();
    let snapshot = InventoryJsonDecoder::with_catalog(&catalog)
        .decode(&serde_json::to_vec(&payload).unwrap())
        .unwrap();
    let mastered = |suffix: &str| {
        snapshot
            .entries()
            .iter()
            .find(|entry| entry.item.id.as_str().ends_with(suffix))
            .unwrap()
            .mastered
    };

    assert!(mastered("Rifle/AtThreshold"));
    assert!(!mastered("Rifle/BelowThreshold"));
    assert!(mastered("AtThreshold/AtThreshold"));
    assert!(!mastered("BelowThreshold/BelowThreshold"));
    assert!(mastered("SentinelTypes/Carrier"));
    assert!(mastered("Gear/SectionClassifiedWeapon"));
}

#[test]
fn known_rank_forty_items_require_the_rank_forty_threshold() {
    let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
    payload["XPInfo"] = serde_json::json!([
        {"ItemType":"/Lotus/Weapons/Tenno/Melee/Paracesis","XP":799999}
    ]);
    let catalog = mastery_catalog();
    let below = InventoryJsonDecoder::with_catalog(&catalog)
        .decode(&serde_json::to_vec(&payload).unwrap())
        .unwrap();
    assert!(
        !below
            .entries()
            .iter()
            .find(|entry| entry.item.id.as_str().ends_with("Paracesis"))
            .unwrap()
            .mastered
    );

    payload["XPInfo"][0]["XP"] = serde_json::json!(800000);
    let complete = InventoryJsonDecoder::with_catalog(&catalog)
        .decode(&serde_json::to_vec(&payload).unwrap())
        .unwrap();
    assert!(
        complete
            .entries()
            .iter()
            .find(|entry| entry.item.id.as_str().ends_with("Paracesis"))
            .unwrap()
            .mastered
    );
}

#[test]
fn incomplete_truncated_or_structurally_wrong_payload_is_rejected() {
    let decoder = InventoryJsonDecoder::default();
    let truncated = &complete_payload()[..complete_payload().len() - 3];
    assert_eq!(
        decoder.decode(truncated),
        Err(AcquisitionError::SnapshotInvalid)
    );

    let missing_section = br#"{"Suits":[],"LongGuns":[],"Pistols":[],"Melee":[],"Sentinels":[],"MiscItems":[],"Recipes":[],"PendingRecipes":[]}"#;
    assert_eq!(
        decoder.decode(missing_section),
        Err(AcquisitionError::SnapshotInvalid)
    );

    let wrong_shape = br#"{"Suits":{},"LongGuns":[],"Pistols":[],"Melee":[],"Sentinels":[],"MiscItems":[],"Recipes":[],"PendingRecipes":[],"XPInfo":[]}"#;
    assert_eq!(
        decoder.decode(wrong_shape),
        Err(AcquisitionError::SnapshotInvalid)
    );
}

#[test]
fn mods_arcanes_sculptures_and_armaments_are_tracked_and_each_rank_is_its_own_row() {
    let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
    payload["RawUpgrades"] = serde_json::json!([
        {"ItemType":"/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod","ItemCount":3,
         "LastAdded":{"$oid":"6889f4a4a1b2c3d4e5f60718"}},
        {"ItemType":"/Lotus/Upgrades/CosmeticEnhancers/Melee/ArcaneAvenger","ItemCount":2},
        {"ItemType":"/Lotus/Powersuits/Trinity/LinkAugmentCard","ItemCount":1}
    ]);
    payload["Upgrades"] = serde_json::json!([
        {"ItemId":{"$oid":"6889f4a4a1b2c3d4e5f60719"},
         "ItemType":"/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod",
         "UpgradeFingerprint":"{\"lvl\":5}"},
        {"ItemId":{"$oid":"6889f4a4a1b2c3d4e5f6071c"},
         "ItemType":"/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod",
         "UpgradeFingerprint":"{\"lvl\":5}"},
        {"ItemId":{"$oid":"6889f4a4a1b2c3d4e5f6071d"},
         "ItemType":"/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod",
         "UpgradeFingerprint":"{\"lvl\":10}"},
        {"ItemId":{"$oid":"6889f4a4a1b2c3d4e5f6071a"},
         "ItemType":"/Lotus/Upgrades/Mods/Randomized/LotusRifleRandomModRare",
         "UpgradeFingerprint":"{\"compat\":\"/Lotus/Weapons/Tenno/Rifle/Braton\"}"}
    ]);
    payload["FusionTreasures"] = serde_json::json!([{"ItemType":"/Lotus/Types/Items/FusionTreasures/OroFusexF",
                            "ItemCount":2,"Sockets":1}]);
    payload["CrewShipWeapons"] = serde_json::json!([{"ItemId":{"$oid":"6889f4a4a1b2c3d4e5f6071b"},
                            "ItemType":"/Lotus/Weapons/CrewShip/Turret/Zetki/ZetkiPhoton",
                            "UpgradeFingerprint":"{}","UpgradeType":"","UpgradeVer":101}]);

    let snapshot = InventoryJsonDecoder::default()
        .decode(&serde_json::to_vec(&payload).unwrap())
        .unwrap();
    let by_id = |id: &str| {
        snapshot
            .entries()
            .iter()
            .find(|entry| entry.item.id.as_str() == id)
            .unwrap_or_else(|| panic!("no entry for {id}"))
            .clone()
    };

    // Serration is held at three ranks, so it is three holdings worth three different prices:
    // 3p, and whatever a rank-5 and a rank-10 copy fetch. Summed onto one row, the only price the
    // row could honestly show is the unranked one, and the ranked copies would be given away.
    let unranked = by_id("/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod");
    assert_eq!(unranked.quantity, 3);
    assert_eq!(unranked.rank, None);
    assert_eq!(unranked.item.category, Category::Mod);
    assert!(!unranked.mastered);

    let rank_five = by_id("/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod#5");
    assert_eq!(
        rank_five.quantity, 2,
        "two copies at the same rank share a row"
    );
    assert_eq!(rank_five.rank, Some(5));
    assert_eq!(rank_five.item.name, "Weapon Damage Amount Mod");
    assert_eq!(rank_five.item.category, Category::Mod);

    assert_eq!(
        by_id("/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod#10").rank,
        Some(10)
    );

    // A riven's fingerprint carries rolled stats and no `lvl`, which is rank 0, not a parse failure.
    let riven = by_id("/Lotus/Upgrades/Mods/Randomized/LotusRifleRandomModRare");
    assert_eq!(riven.quantity, 1);
    assert_eq!(riven.rank, None);

    assert_eq!(
        by_id("/Lotus/Upgrades/CosmeticEnhancers/Melee/ArcaneAvenger")
            .item
            .category,
        Category::Arcane
    );

    // An augment mod lives at its Warframe's own path. Categorised by that path it would read as a
    // Frame the player has never owned.
    let augment = by_id("/Lotus/Powersuits/Trinity/LinkAugmentCard");
    assert_eq!(augment.item.category, Category::Mod);
    assert_eq!(augment.quantity, 1);

    let sculpture = by_id("/Lotus/Types/Items/FusionTreasures/OroFusexF");
    assert_eq!(sculpture.quantity, 2);
    assert_eq!(sculpture.item.category, Category::Resource);

    assert_eq!(
        by_id("/Lotus/Weapons/CrewShip/Turret/Zetki/ZetkiPhoton")
            .item
            .category,
        Category::Weapon
    );
}

/// The ceiling decides which of the market's two quotes a copy is owed, so it has to come from the
/// catalogue, and a riven's published ceiling is a sentinel that has to be refused.
#[test]
fn ranked_copies_carry_the_ceiling_the_catalogue_can_vouch_for() {
    let catalog = CatalogIndex::from_wfcd_json(
        br#"[
          {"uniqueName":"/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod","name":"Serration","type":"Rifle Mod","category":"Mods","masterable":false,"fusionLimit":10},
          {"uniqueName":"/Lotus/Upgrades/Mods/Randomized/LotusRifleRandomModRare","name":"Rifle Riven Mod","type":"Rifle Mod","category":"Mods","masterable":false,"fusionLimit":515}
        ]"#,
    )
    .unwrap();
    let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
    payload["Upgrades"] = serde_json::json!([
        {"ItemType":"/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod","UpgradeFingerprint":"{\"lvl\":10}"},
        {"ItemType":"/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod","UpgradeFingerprint":"{\"lvl\":8}"},
        {"ItemType":"/Lotus/Upgrades/Mods/Randomized/LotusRifleRandomModRare","UpgradeFingerprint":"{\"lvl\":3}"}
    ]);
    let snapshot = InventoryJsonDecoder::with_catalog(&catalog)
        .decode(&serde_json::to_vec(&payload).unwrap())
        .unwrap();
    let by_id = |id: &str| {
        snapshot
            .entries()
            .iter()
            .find(|entry| entry.item.id.as_str() == id)
            .unwrap_or_else(|| panic!("no entry for {id}"))
    };

    let maxed = by_id("/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod#10");
    assert_eq!(maxed.max_rank, Some(10));
    assert_eq!(maxed.at_max_rank(), Some(true));
    assert_eq!(maxed.item.name, "Serration");

    let partial = by_id("/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod#8");
    assert_eq!(partial.at_max_rank(), Some(false));

    // 515 is not a rank. Believed, a maxed rank-3 riven can never reach its ceiling and is quoted
    // forever as a card somebody abandoned part-way up.
    let riven = by_id("/Lotus/Upgrades/Mods/Randomized/LotusRifleRandomModRare#3");
    assert_eq!(riven.max_rank, None);
    assert_eq!(riven.at_max_rank(), None);
}

/// The four sections above were added to the decoder after the others, so an account holding
/// nothing in one of them must still sync. Only the sections that were always authoritative are
/// allowed to reject a snapshot by their absence.
#[test]
fn a_section_the_account_has_nothing_in_is_omitted_not_broken() {
    // `inventory.php` leaves a section out entirely when the account holds nothing in it: no
    // Necramech means no `MechSuits`, no Amp means no `OperatorAmps`. Requiring every section
    // turned "this player has not reached Deimos yet" into a whole failed read.
    let optional = [
        "Suits",
        "LongGuns",
        "Pistols",
        "Melee",
        "Sentinels",
        "MiscItems",
        "Recipes",
        "PendingRecipes",
        "XPInfo",
        "SpaceSuits",
        "SpaceMelee",
        "SpaceGuns",
        "SentinelWeapons",
        "KubrowPets",
        "OperatorAmps",
        "MechSuits",
    ];
    for field in optional {
        let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
        payload.as_object_mut().unwrap().remove(field);
        let snapshot = InventoryJsonDecoder::default()
            .decode(&serde_json::to_vec(&payload).unwrap())
            .unwrap_or_else(|error| panic!("omitting {field} must still decode, got {error:?}"));
        assert!(
            !snapshot.entries().is_empty(),
            "omitting {field} must keep every other section"
        );
    }

    // The one section this account genuinely has nothing in.
    let no_mechs: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
    let with_mechs = InventoryJsonDecoder::default()
        .decode(&serde_json::to_vec(&no_mechs).unwrap())
        .unwrap();
    let mut stripped = no_mechs;
    stripped.as_object_mut().unwrap().remove("MechSuits");
    assert_eq!(
        InventoryJsonDecoder::default()
            .decode(&serde_json::to_vec(&stripped).unwrap())
            .unwrap()
            .entries(),
        with_mechs.entries(),
        "an omitted empty section decodes the same as an explicitly empty one"
    );
}

#[test]
fn the_sync_marker_is_required_and_a_snapshot_holding_nothing_is_not_believed() {
    let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
    payload.as_object_mut().unwrap().remove("LastInventorySync");
    assert_eq!(
        InventoryJsonDecoder::default().decode(&serde_json::to_vec(&payload).unwrap()),
        Err(AcquisitionError::SnapshotInvalid),
        "without the sync marker this is not an inventory response"
    );

    // Sections are optional one at a time, not all at once: no logged-in account owns nothing, so
    // a response that decodes to an empty collection is a response that was not understood.
    assert_eq!(
        InventoryJsonDecoder::default()
            .decode(br#"{"LastInventorySync":{"$date":{"$numberLong":"1753392000000"}}}"#),
        Err(AcquisitionError::SnapshotInvalid),
        "a snapshot with no holdings at all must not read as an empty collection"
    );
}

/// One unreadable row must cost that row, not the account.
///
/// The game's own client logs `Inventory has NULL item` against the same response it hands us and
/// carries on; a reported Steam Deck read failed the whole snapshot on exactly that. `ItemType`
/// being explicitly `null` is not a missing key, so `#[serde(default)]` never covered it.
#[test]
fn one_unreadable_row_is_skipped_rather_than_failing_the_account() {
    let decoder = InventoryJsonDecoder::default();
    let unreadable_rows = [
        r#"{"ItemType":null}"#,
        "null",
        r#"{"ItemCount":3}"#,
        r#"{"ItemType":"not-a-canonical-item-path"}"#,
        r#"{"ItemType":"/Lotus/Types/Items/MiscItems/Negative","ItemCount":-1}"#,
        r#"{"ItemType":"/Lotus/Types/Items/MiscItems/Wrong","ItemCount":"four"}"#,
    ];
    for row in unreadable_rows {
        let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
        payload["MiscItems"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::from_str(row).unwrap());
        let snapshot = decoder
            .decode(&serde_json::to_vec(&payload).unwrap())
            .unwrap_or_else(|error| panic!("row {row} must be skipped, got {error:?}"));
        assert_eq!(
            snapshot.entries().len(),
            8,
            "row {row} must cost only itself"
        );
    }
}

/// A section that is `null` rather than absent or empty is still just that section.
#[test]
fn a_null_section_reads_as_an_empty_one() {
    let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
    payload["MechSuits"] = serde_json::Value::Null;
    payload["Pistols"] = serde_json::Value::Null;

    let snapshot = InventoryJsonDecoder::default()
        .decode(&serde_json::to_vec(&payload).unwrap())
        .unwrap();

    assert_eq!(snapshot.entries().len(), 8);
}

/// Row-level tolerance must not become document-level tolerance: a body that is not an inventory
/// response at all, or one we understood nothing in, is still a failed read.
#[test]
fn a_wholly_unreadable_document_is_still_rejected() {
    let decoder = InventoryJsonDecoder::default();
    let truncated = &complete_payload()[..complete_payload().len() - 3];
    assert_eq!(
        decoder.decode(truncated),
        Err(AcquisitionError::SnapshotInvalid)
    );

    let every_row_unreadable = br#"{"LastInventorySync":1,"Suits":[{"ItemType":null},null],"MiscItems":[{"ItemType":"nope"}]}"#;
    assert_eq!(
        decoder.decode(every_row_unreadable),
        Err(AcquisitionError::SnapshotInvalid),
        "understanding no row at all is a failed read, not an empty account"
    );
}

#[test]
fn stable_ids_preserve_paths_and_labels_split_acronyms_and_digits() {
    let payload = String::from_utf8(complete_payload()).unwrap().replace(
        "/Lotus/Weapons/Tenno/Rifle/Braton",
        "/Lotus/Weapons/Tenno/Rifle/SomaPrimeMK2",
    );
    let snapshot = InventoryJsonDecoder::default()
        .decode(payload.as_bytes())
        .unwrap();
    let entry = snapshot
        .entries()
        .iter()
        .find(|entry| entry.item.id.as_str().ends_with("SomaPrimeMK2"))
        .unwrap();
    assert_eq!(
        entry.item.id.as_str(),
        "/Lotus/Weapons/Tenno/Rifle/SomaPrimeMK2"
    );
    assert_eq!(entry.item.name, "Soma Prime MK 2");
}

fn mastery_catalog() -> CatalogIndex {
    CatalogIndex::from_wfcd_json(
        br#"[
          {"uniqueName":"/Lotus/Weapons/Tenno/Rifle/AtThreshold","name":"At Threshold","type":"Rifle","category":"Primary","masterable":true},
          {"uniqueName":"/Lotus/Weapons/Tenno/Rifle/BelowThreshold","name":"Below Threshold","type":"Rifle","category":"Primary","masterable":true},
          {"uniqueName":"/Lotus/Powersuits/AtThreshold/AtThreshold","name":"At Threshold","type":"Warframe","category":"Warframes","masterable":true},
          {"uniqueName":"/Lotus/Powersuits/BelowThreshold/BelowThreshold","name":"Below Threshold","type":"Warframe","category":"Warframes","masterable":true},
          {"uniqueName":"/Lotus/Types/Sentinels/SentinelTypes/Carrier","name":"Carrier","type":"Sentinel","category":"Companions","masterable":true},
          {"uniqueName":"/Lotus/Gear/SectionClassifiedWeapon","name":"Section Classified Weapon","type":"Rifle","category":"Primary","masterable":true},
          {"uniqueName":"/Lotus/Weapons/Tenno/Melee/Paracesis","name":"Paracesis","type":"Melee","category":"Melee","masterable":true}
        ]"#,
    )
    .unwrap()
}

#[test]
fn decoding_with_facts_keeps_affinity_and_pending_builds() {
    let payload = complete_payload();
    let (_, facts) = InventoryJsonDecoder::default()
        .decode_with_facts(&payload)
        .expect("decodes");
    assert_eq!(facts.xp("/Lotus/Powersuits/Excalibur/Excalibur"), 900_000);
    assert_eq!(facts.xp("/Lotus/Not/In/The/Payload"), 0);
    assert_eq!(
        facts.pending("/Lotus/Types/Recipes/Weapons/LexPrimeBlueprint"),
        1
    );
}

fn pending(snapshot: &warframe_domain::InventorySnapshot, id: &str) -> (u32, Option<u32>) {
    let entry = snapshot
        .entries()
        .iter()
        .find(|entry| entry.item.id.as_str() == id)
        .unwrap_or_else(|| panic!("no entry for {id}"));
    (entry.quantity, entry.pending)
}

/// The quantity is what is left after the builds, so a blueprint whose only copy is building reads
/// zero, and two copies with one building read one, the same as an untouched single copy. Only the
/// stored build count tells "one to build" from "one to build and one building".
#[test]
fn foundry_builds_are_kept_on_the_blueprint_row() {
    const LEX: &str = "/Lotus/Types/Recipes/Weapons/LexPrimeBlueprint";
    const FORMA: &str = "/Lotus/Types/Recipes/Components/FormaBlueprint";
    const ASH: &str = "/Lotus/Types/Recipes/WarframeRecipes/AshPrimeBlueprint";
    let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
    payload["Recipes"] = serde_json::json!([
        {"ItemType": LEX, "ItemCount": 2},
        {"ItemType": FORMA, "ItemCount": 3},
        {"ItemType": ASH, "ItemCount": 1},
    ]);
    payload["PendingRecipes"] = serde_json::json!([
        {"ItemType": LEX, "ItemCount": 1},
        {"ItemType": ASH, "ItemCount": 1},
    ]);

    let snapshot = decode_value(&payload);

    assert_eq!(pending(&snapshot, LEX), (1, Some(1)));
    assert_eq!(pending(&snapshot, ASH), (0, Some(1)));
    assert_eq!(pending(&snapshot, FORMA), (3, Some(0)));
    // Builds are keyed by recipe, so nothing else can carry one.
    assert_eq!(
        pending(&snapshot, "/Lotus/Powersuits/Excalibur/Excalibur").1,
        None
    );
    assert_eq!(
        pending(&snapshot, "/Lotus/Types/Items/MiscItems/ArgonCrystal").1,
        None
    );
}

/// A young account omits the section it has nothing in. Nothing building is then the honest read.
#[test]
fn no_pending_section_means_nothing_building() {
    let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
    payload.as_object_mut().unwrap().remove("PendingRecipes");

    let snapshot = decode_value(&payload);

    assert_eq!(
        pending(&snapshot, "/Lotus/Types/Recipes/Weapons/LexPrimeBlueprint"),
        (2, Some(0))
    );
}

#[test]
fn foundry_builds_can_outnumber_or_replace_the_recipe_stack() {
    for owned in [None, Some(1)] {
        let mut payload = json!({"LastInventorySync": 1, "PendingRecipes": [
            {"ItemType": BRONCO_BP}, {"ItemType": BRONCO_BP, "ItemCount": 2}
        ]});
        if let Some(count) = owned {
            payload["Recipes"] = json!([{"ItemType": BRONCO_BP, "ItemCount": count}]);
        }
        let (snapshot, facts) = InventoryJsonDecoder::default()
            .decode_with_facts(&serde_json::to_vec(&payload).unwrap())
            .unwrap();
        assert_eq!(pending(&snapshot, BRONCO_BP), (0, Some(3)));
        assert_eq!(facts.pending(BRONCO_BP), 3);
    }
}

#[test]
fn only_recipe_rows_have_a_foundry_count_with_or_without_the_catalog() {
    let recipe = "/Lotus/Types/Recipes/Restoratives/TestRestore";
    let payload = json!({"LastInventorySync": 1,
        "MiscItems": [{"ItemType": BRONCO_BARREL}, {"ItemType": recipe}],
        "Recipes": [{"ItemType": BRONCO_BP}, {"ItemType": recipe}], "PendingRecipes": []
    });
    let bytes = serde_json::to_vec(&payload).unwrap();
    let catalog = common::recipes::catalog();
    for decoder in [
        InventoryJsonDecoder::default(),
        InventoryJsonDecoder::with_catalog(&catalog),
    ] {
        let snapshot = decoder.decode(&bytes).unwrap();
        assert_eq!(pending(&snapshot, BRONCO_BARREL), (1, None));
        assert_eq!(pending(&snapshot, BRONCO_BP), (1, Some(0)));
        assert_eq!(pending(&snapshot, recipe), (2, Some(0)));
    }
}

#[test]
fn a_zero_recipe_count_marks_an_existing_row_but_does_not_create_one() {
    let path = "/Lotus/Types/Recipes/Restoratives/TestRestore";
    for section in ["Recipes", "PendingRecipes"] {
        let mut payload = json!({"LastInventorySync": 1,
            "MiscItems": [{"ItemType": BRONCO_BARREL}, {"ItemType": path}],
            section: [{"ItemType": path, "ItemCount": 0}, {"ItemType": FORMA_BP, "ItemCount": 0}]
        });
        let snapshot = decode_value(&payload);
        assert_eq!(pending(&snapshot, path), (1, Some(0)));
        assert!(
            !snapshot
                .entries()
                .iter()
                .any(|e| e.item.id.as_str() == FORMA_BP)
        );

        payload["PendingRecipes"] = json!([
            {"ItemType": path}, {"ItemType": path, "ItemCount": 0}
        ]);
        assert_eq!(pending(&decode_value(&payload), path), (0, Some(1)));
    }
}

#[test]
fn an_unreadable_foundry_section_does_not_mean_nothing_is_building() {
    for section in [json!(null), json!({"ItemType": BRONCO_BP}), json!(false)] {
        let snapshot = decode_value(&json!({"LastInventorySync": 1,
            "Recipes": [{"ItemType": BRONCO_BP}], "PendingRecipes": section
        }));
        assert_eq!(pending(&snapshot, BRONCO_BP), (1, None));
    }
}

#[test]
fn an_unreadable_count_only_invalidates_its_own_recipe() {
    let valid = json!({"ItemType": BRONCO_BP});
    for count in [json!(null), json!("one"), json!(-1), json!(0.5)] {
        let bad = json!({"ItemType": BRONCO_BP, "ItemCount": count});
        for builds in [json!([valid, bad]), json!([bad, valid])] {
            let payload = json!({"LastInventorySync": 1, "PendingRecipes": builds,
                "Recipes": [{"ItemType": BRONCO_BP, "ItemCount": 2}, {"ItemType": FORMA_BP}]
            });
            let (snapshot, facts) = InventoryJsonDecoder::default()
                .decode_with_facts(&serde_json::to_vec(&payload).unwrap())
                .unwrap();
            assert_eq!(pending(&snapshot, BRONCO_BP), (1, None));
            assert_eq!(pending(&snapshot, FORMA_BP), (1, Some(0)));
            assert_eq!(facts.pending(BRONCO_BP), 1);
        }
    }
}

#[test]
fn an_unidentified_build_leaves_no_exact_recipe_totals() {
    let payload = json!({"LastInventorySync": 1,
        "Recipes": [{"ItemType": FORMA_BP}], "MiscItems": [{"ItemType": BRONCO_BARREL}],
        "PendingRecipes": [null, {"ItemType": BRONCO_BP}]
    });
    let (snapshot, facts) = InventoryJsonDecoder::default()
        .decode_with_facts(&serde_json::to_vec(&payload).unwrap())
        .unwrap();
    assert_eq!(pending(&snapshot, BRONCO_BP), (0, None));
    assert_eq!(pending(&snapshot, FORMA_BP), (1, None));
    assert_eq!(pending(&snapshot, BRONCO_BARREL), (1, None));
    assert_eq!(facts.pending(BRONCO_BP), 1);
}

#[test]
fn empty_or_unreadable_counts_alone_do_not_create_a_holding() {
    let payload = json!({"LastInventorySync": 1, "PendingRecipes": [
        {"ItemType": BRONCO_BP, "ItemCount": 0}, {"ItemType": FORMA_BP, "ItemCount": "one"}
    ]});
    assert_eq!(
        InventoryJsonDecoder::default().decode(&serde_json::to_vec(&payload).unwrap()),
        Err(AcquisitionError::SnapshotInvalid)
    );
}

#[test]
fn foundry_counts_do_not_wrap_in_storage_or_on_the_mastery_checklist() {
    let max = u64::from(u32::MAX);
    let catalog = common::recipes::catalog();
    for (counts, available, exact) in [
        (vec![max], 1, Some(u32::MAX)),
        (vec![max + 1], 0, None),
        (vec![max, 1], 0, None),
    ] {
        let builds: Vec<_> = counts
            .into_iter()
            .map(|n| json!({"ItemType": REVENANT_CHASSIS_BP, "ItemCount": n}))
            .collect();
        let payload = json!({"LastInventorySync": 1, "PendingRecipes": builds,
            "MiscItems": [{"ItemType": REVENANT_CHASSIS}],
            "Recipes": [{"ItemType": REVENANT_CHASSIS_BP, "ItemCount": max + 1}]
        });
        let (snapshot, facts) = InventoryJsonDecoder::with_catalog(&catalog)
            .decode_with_facts(&serde_json::to_vec(&payload).unwrap())
            .unwrap();
        assert_eq!(pending(&snapshot, REVENANT_CHASSIS_BP), (available, exact));
        assert_eq!(facts.pending(REVENANT_CHASSIS_BP), u32::MAX);
        let held = Holdings::from_entries(snapshot.entries());
        let mark = MasteryLedger::new(&catalog, &held, Some(&facts))
            .kiosk_mastery("Revenant Prime Chassis Blueprint")
            .unwrap();
        assert_eq!(mark.held, u32::MAX);
    }
}

#[test]
fn mastery_rank_follows_the_affinity_curve_and_caps_at_max_rank() {
    assert_eq!(mastery_rank(Category::Weapon, 0, 30), Some(0));
    assert_eq!(mastery_rank(Category::Weapon, 449_999, 30), Some(29));
    assert_eq!(mastery_rank(Category::Weapon, 450_000, 30), Some(30));
    assert_eq!(mastery_rank(Category::Weapon, 9_999_999, 30), Some(30));
    assert_eq!(mastery_rank(Category::Weapon, 800_000, 40), Some(40));
    assert_eq!(mastery_rank(Category::Frame, 196_000, 30), Some(14));
    assert_eq!(mastery_rank(Category::PrimePart, 10, 30), None);
}

const SERRATION: &str = "/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod";
const VITALITY: &str = "/Lotus/Upgrades/Mods/Warframe/AvatarHealthMaxMod";

/// One `Upgrades` row: a fused copy, named in a build by its id.
fn fused_copy(id: &str, path: &str, rank: u32) -> serde_json::Value {
    serde_json::json!({
        "ItemId": {"$oid": id},
        "ItemType": path,
        "UpgradeFingerprint": format!("{{\"lvl\":{rank}}}"),
    })
}

fn decode_value(payload: &serde_json::Value) -> warframe_domain::InventorySnapshot {
    InventoryJsonDecoder::default()
        .decode(&serde_json::to_vec(payload).unwrap())
        .unwrap()
}

fn equipped(snapshot: &warframe_domain::InventorySnapshot, id: &str) -> Option<u32> {
    snapshot
        .entries()
        .iter()
        .find(|entry| entry.item.id.as_str() == id)
        .unwrap_or_else(|| panic!("no entry for {id}"))
        .equipped
}

/// One copy serves every build it is slotted in, so a copy in three builds is still one copy in
/// use. Counted per slot, a seller is told they have fewer spare copies than they do.
#[test]
fn installed_copies_count_once_per_copy_on_the_row_they_belong_to() {
    let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
    payload["RawUpgrades"] = serde_json::json!([{"ItemType": SERRATION, "ItemCount": 3}]);
    payload["Upgrades"] = serde_json::json!([
        fused_copy("6889f4a4a1b2c3d4e5f60a01", SERRATION, 10),
        fused_copy("6889f4a4a1b2c3d4e5f60a02", SERRATION, 10),
        fused_copy("6889f4a4a1b2c3d4e5f60a03", SERRATION, 0),
        fused_copy("6889f4a4a1b2c3d4e5f60a04", VITALITY, 3),
    ]);
    payload["Suits"][0]["Configs"] = serde_json::json!([
        {"Upgrades": ["6889f4a4a1b2c3d4e5f60a01", {"$oid": "6889f4a4a1b2c3d4e5f60a04"}, SERRATION, "", null]},
        {"Upgrades": ["6889f4a4a1b2c3d4e5f60a01"]},
    ]);
    // A Conclave build is still a build: a copy slotted only there is not free to sell.
    payload["LongGuns"][0]["Configs"] = serde_json::json!([
        {"Upgrades": ["6889f4a4a1b2c3d4e5f60a01", SERRATION],
         "PvpUpgrades": [{"$id": "6889f4a4a1b2c3d4e5f60a03"}]},
    ]);

    let snapshot = decode_value(&payload);

    // The unranked stack holds the three raw copies and the rank-0 instance: the raw path is one
    // copy however many slots name it, and the instance is another.
    assert_eq!(equipped(&snapshot, SERRATION), Some(2));
    assert_eq!(
        equipped(&snapshot, &format!("{SERRATION}#10")),
        Some(1),
        "one id in three slots is one copy"
    );
    assert_eq!(equipped(&snapshot, &format!("{VITALITY}#3")), Some(1));
    // Gear is in use by sitting in a loadout, which this count does not read.
    assert_eq!(
        equipped(&snapshot, "/Lotus/Powersuits/Excalibur/Excalibur"),
        None
    );
    assert_eq!(
        equipped(&snapshot, "/Lotus/Weapons/Tenno/Rifle/Braton"),
        None
    );
    // Nothing can be installed in a resource, a relic or a blueprint, so none of one is in use.
    for id in [
        "/Lotus/Types/Items/MiscItems/ArgonCrystal",
        "/Lotus/Types/Projections/LithA1Bronze",
        "/Lotus/Types/Recipes/Weapons/LexPrimeBlueprint",
    ] {
        assert_eq!(equipped(&snapshot, id), Some(0), "{id}");
    }
}

/// Exalted weapons, the Parazon and the Operator keep their mods in sections that hold no
/// tradeable gear of their own. Missing them would offer their mods for sale as spares.
#[test]
fn builds_on_exalted_weapons_the_parazon_and_operator_loadouts_count() {
    let requiem = "/Lotus/Upgrades/Mods/DataSpike/Potency/GainAntivirusAndSpeedOnUseMod";
    let pressure_point = "/Lotus/Upgrades/Mods/Melee/WeaponMeleeDamageMod";
    let arcane = "/Lotus/Upgrades/CosmeticEnhancers/OperatorArmour/ArmourOnOperatorMode";
    let exalted = "/Lotus/Powersuits/Excalibur/DoomSword";
    let parazon = "/Lotus/Weapons/Tenno/HackingDevices/TnHackingDevice/TnHackingDeviceWeapon";
    let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
    payload["RawUpgrades"] = serde_json::json!([{"ItemType": requiem, "ItemCount": 2}]);
    payload["Upgrades"] = serde_json::json!([
        fused_copy("6889f4a4a1b2c3d4e5f60a05", pressure_point, 5),
        fused_copy("6889f4a4a1b2c3d4e5f60a06", arcane, 2),
    ]);
    payload["SpecialItems"] = serde_json::json!([{
        "ItemType": exalted,
        "ItemId": {"$oid": "6889f4a4a1b2c3d4e5f60b01"},
        "Configs": [{"Upgrades": [{"$oid": "6889f4a4a1b2c3d4e5f60a05"}]}],
    }]);
    payload["DataKnives"] = serde_json::json!([{
        "ItemType": parazon,
        "Configs": [{"Upgrades": [requiem]}],
    }]);
    payload["OperatorLoadOuts"] = serde_json::json!([{
        "ItemId": {"$oid": "6889f4a4a1b2c3d4e5f60b02"},
        "Upgrades": ["6889f4a4a1b2c3d4e5f60a06"],
    }]);

    let snapshot = decode_value(&payload);

    assert_eq!(equipped(&snapshot, &format!("{pressure_point}#5")), Some(1));
    assert_eq!(equipped(&snapshot, requiem), Some(1));
    let arcane_row = snapshot
        .entries()
        .iter()
        .find(|entry| entry.item.id.as_str() == format!("{arcane}#2"))
        .unwrap();
    assert_eq!(arcane_row.item.category, Category::Arcane);
    assert_eq!(arcane_row.equipped, Some(1));
    // Read for their builds only: neither is a holding the collection lists.
    for id in [exalted, parazon] {
        assert!(
            snapshot
                .entries()
                .iter()
                .all(|entry| entry.item.id.as_str() != id),
            "{id} must not become a holding"
        );
    }
}

/// A slot written in a shape this decoder has not seen is skipped, and so is a build that is not a
/// list. Failing the read over one would cost the account its snapshot.
#[test]
fn an_unreadable_slot_or_build_changes_no_row() {
    let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
    payload["RawUpgrades"] = serde_json::json!([{"ItemType": SERRATION, "ItemCount": 2}]);
    payload["Suits"][0]["Configs"] = serde_json::json!([
        {"Upgrades": ["6889f4a4a1b2c3d4e5f60aff", 42, {"foo": 1}, ["x"], "NotAPath", SERRATION]},
        {"Upgrades": 7},
    ]);
    payload["LongGuns"][0]["Configs"] = serde_json::json!("not a list");

    let snapshot = decode_value(&payload);

    assert_eq!(equipped(&snapshot, SERRATION), Some(1));
    assert_eq!(
        equipped(&snapshot, "/Lotus/Types/Items/MiscItems/ArgonCrystal"),
        Some(0)
    );
}

/// Zero in use is a claim. A response in which no build names anything held cannot support it: a
/// young account with empty builds, or a format the decoder no longer reads.
#[test]
fn equip_state_stays_unknown_when_no_build_reference_resolves() {
    let base = || {
        let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
        payload["RawUpgrades"] = serde_json::json!([{"ItemType": SERRATION, "ItemCount": 2}]);
        payload
    };
    let no_configs = base();
    let mut empty_builds = base();
    // What a post-tutorial account sends.
    empty_builds["Suits"][0]["Configs"] = serde_json::json!([{}, {}, {}]);
    let mut nothing_held = base();
    nothing_held["Suits"][0]["Configs"] = serde_json::json!([
        {"Upgrades": ["6889f4a4a1b2c3d4e5f60aff", "/Lotus/Upgrades/Mods/Never/Held"]},
    ]);

    for (case, payload) in [
        ("no Configs", no_configs),
        ("empty builds", empty_builds),
        ("nothing held", nothing_held),
    ] {
        let snapshot = decode_value(&payload);
        for entry in snapshot.entries() {
            assert_eq!(entry.equipped, None, "{case}: {}", entry.item.id.as_str());
        }
    }
}

/// The path form and the instance form can name the same single copy once an attach converts it.
#[test]
fn installed_copies_never_exceed_the_copies_held() {
    let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
    payload["Upgrades"] = serde_json::json!([fused_copy("6889f4a4a1b2c3d4e5f60a03", VITALITY, 0)]);
    payload["Suits"][0]["Configs"] = serde_json::json!([
        {"Upgrades": ["6889f4a4a1b2c3d4e5f60a03"]},
        {"Upgrades": [VITALITY]},
    ]);

    let snapshot = decode_value(&payload);

    let vitality = snapshot
        .entries()
        .iter()
        .find(|entry| entry.item.id.as_str() == VITALITY)
        .unwrap();
    assert_eq!(vitality.quantity, 1);
    assert_eq!(vitality.equipped, Some(1));
}

/// A section the decoder never walks hides its builds, and their copies are then offered as spare.
/// The names are SpaceNinjaServer's `equipmentKeys` and the three Operator loadouts; a misspelt one
/// reads as an empty section.
#[test]
fn every_section_that_holds_a_build_is_read() {
    let equipment = [
        "Suits",
        "LongGuns",
        "Pistols",
        "Melee",
        "SpecialItems",
        "Sentinels",
        "SentinelWeapons",
        "SpaceSuits",
        "SpaceGuns",
        "SpaceMelee",
        "Hoverboards",
        "OperatorAmps",
        "Antiques",
        "MoaPets",
        "Scoops",
        "Horses",
        "DrifterGuns",
        "DrifterMelee",
        "Motorcycles",
        "CrewShips",
        "DataKnives",
        "MechSuits",
        "CrewShipHarnesses",
        "KubrowPets",
        "CrewShipWeapons",
        "CrewShipSalvagedWeapons",
        "OperatorSuits",
    ];
    let loadouts = ["OperatorLoadOuts", "AdultOperatorLoadOuts", "KahlLoadOuts"];
    let base = || {
        let mut payload: serde_json::Value = serde_json::from_slice(&complete_payload()).unwrap();
        payload["RawUpgrades"] = serde_json::json!([{"ItemType": SERRATION, "ItemCount": 1}]);
        payload
    };
    let builds = equipment
        .into_iter()
        .map(|section| {
            let mut payload = base();
            payload[section] = serde_json::json!([{
                "ItemType": "/Lotus/Types/Game/BuildHolder",
                "Configs": [{"Upgrades": [SERRATION]}],
            }]);
            (section, payload)
        })
        .chain(loadouts.into_iter().map(|section| {
            let mut payload = base();
            payload[section] = serde_json::json!([{"Upgrades": [SERRATION]}]);
            (section, payload)
        }));

    for (section, payload) in builds {
        assert_eq!(
            equipped(&decode_value(&payload), SERRATION),
            Some(1),
            "{section}"
        );
    }
}
