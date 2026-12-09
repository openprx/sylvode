#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::literal_string_with_formatting_args
)]

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use serde_json::{Value, json};
use sv_package::{
    ALLOWED_SPDX_LICENSES, ErrorCode, ImportOptions, Limits, MANIFEST_NAME, TemplateFormat, generate_pkcs8,
    import_template, keypair_from_pkcs8, pack, public_key, unpack, validate_spdx_license, write_package_dir,
};

fn unique_temp_dir(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("sv-template-import-{label}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn ephemeral_key() -> ring::signature::Ed25519KeyPair {
    let pkcs8 = generate_pkcs8().expect("keygen");
    keypair_from_pkcs8(&pkcs8).expect("pair")
}

fn baserow_crm_fixture() -> Value {
    json!({
        "name": "Retail CRM & Orders",
        "description": "Multi-table CRM with companies and linked orders",
        "license": "MIT",
        "tables": [
            {
                "id": 101,
                "name": "Companies",
                "fields": [
                    { "name": "Company Name", "type": "text", "primary": true },
                    { "name": "Industry", "type": "single_select", "select_options": [
                        { "value": "Retail" },
                        { "value": "Manufacturing" },
                        { "value": "Healthcare" }
                    ]},
                    { "name": "Tags", "type": "multiple_select", "select_options": [
                        { "value": "VIP" },
                        { "value": "Enterprise" }
                    ]},
                    { "name": "Website", "type": "url" },
                    { "name": "Contact Email", "type": "email" },
                    { "name": "Phone", "type": "phone_number" },
                    { "name": "Active", "type": "boolean" },
                    { "name": "Rating", "type": "rating" },
                    { "name": "Notes", "type": "long_text" },
                    { "name": "Created At", "type": "created_on" }
                ]
            },
            {
                "id": 102,
                "name": "Orders",
                "fields": [
                    { "name": "Order Code", "type": "text", "primary": true },
                    { "name": "Customer", "type": "link_row", "link_row_table_id": 101, "link_row_multiple_relationships": false },
                    { "name": "Amount", "type": "number", "number_decimal_places": 2 },
                    { "name": "Quantity", "type": "number", "number_decimal_places": 0 },
                    { "name": "Order Date", "type": "date", "date_include_time": false },
                    { "name": "Shipped At", "type": "date", "date_include_time": true },
                    { "name": "Invoice File", "type": "file" },
                    { "name": "Total Calc", "type": "formula", "formula": "field('Amount') * field('Quantity')" },
                    { "name": "Paid", "type": "boolean" }
                ]
            }
        ]
    })
}

fn xlsform_inspection_fixture() -> Value {
    json!({
        "title": "Field Safety Inspection",
        "title_i18n": {
            "en": "Field Safety Inspection",
            "zh": "现场安全巡检"
        },
        "settings": {
            "form_id": "safety_inspection",
            "form_title": "Field Safety Inspection",
            "default_language": "English"
        },
        "survey": [
            {
                "type": "text",
                "name": "site_code",
                "label::English": "Site Code",
                "label::Chinese": "站点编号",
                "required": "yes"
            },
            {
                "type": "date",
                "name": "inspection_date",
                "label::English": "Inspection Date",
                "label::Chinese": "巡检日期",
                "required": true
            },
            {
                "type": "select_one severity_list",
                "name": "severity",
                "label": { "en": "Severity Level", "zh": "严重等级" },
                "required": "yes"
            },
            {
                "type": "select_multiple hazard_list",
                "name": "hazards",
                "label::English": "Observed Hazards",
                "label::Chinese": "发现隐患"
            },
            {
                "type": "begin_group",
                "name": "measurements",
                "label::English": "Measurements",
                "label::Chinese": "测量数据"
            },
            {
                "type": "decimal",
                "name": "temperature_c",
                "label::English": "Temperature (C)",
                "label::Chinese": "温度 (摄氏度)",
                "relevant": "${severity} = 'high'"
            },
            {
                "type": "integer",
                "name": "headcount",
                "label::English": "On-site Headcount",
                "label::Chinese": "现场人数"
            },
            {
                "type": "geopoint",
                "name": "gps_location",
                "label::English": "GPS Location",
                "label::Chinese": "定位坐标"
            },
            {
                "type": "image",
                "name": "evidence_photo",
                "label::English": "Evidence Photo",
                "label::Chinese": "现场照片"
            },
            {
                "type": "end_group"
            },
            {
                "type": "begin_repeat",
                "name": "checklist_items",
                "label::English": "Checklist Items",
                "label::Chinese": "检查明细"
            },
            {
                "type": "text",
                "name": "item_name",
                "label::English": "Item Name",
                "label::Chinese": "检查项",
                "required": "yes"
            },
            {
                "type": "note",
                "name": "inspector_note",
                "label::English": "Verify PPE compliance",
                "label::Chinese": "核对个人防护装备"
            },
            {
                "type": "end_repeat"
            }
        ],
        "choices": [
            { "list_name": "severity_list", "name": "low", "label::English": "Low", "label::Chinese": "低" },
            { "list_name": "severity_list", "name": "medium", "label::English": "Medium", "label::Chinese": "中" },
            { "list_name": "severity_list", "name": "high", "label::English": "High", "label::Chinese": "高" },
            { "list_name": "hazard_list", "name": "electrical", "label::English": "Electrical", "label::Chinese": "电气隐患" },
            { "list_name": "hazard_list", "name": "chemical", "label::English": "Chemical", "label::Chinese": "化学品" }
        ]
    })
}

#[test]
fn spdx_gate_allows_commercial_friendly_licenses_and_refuses_copyleft_or_unknown() {
    for allowed in ALLOWED_SPDX_LICENSES {
        assert_eq!(validate_spdx_license(allowed).expect("allowed"), *allowed);
    }
    for forbidden in [
        "",
        "   ",
        "GPL-3.0-only",
        "GPL-2.0-or-later",
        "AGPL-3.0",
        "AGPL-3.0-only",
        "LGPL-3.0-only",
        "SSPL-1.0",
        "BUSL-1.1",
        "Proprietary",
        "WTFPL",
        "UNKNOWN-1.0",
    ] {
        let err = validate_spdx_license(forbidden).expect_err(&format!("must refuse `{forbidden}`"));
        assert_eq!(err.code, ErrorCode::ManifestInvalid, "{forbidden}: {err}");
    }

    // Mismatch between --spdx and embedded GPL license is also refused.
    let mut gpl_template = baserow_crm_fixture();
    gpl_template["license"] = json!("GPL-3.0-only");
    let raw = serde_json::to_vec(&gpl_template).expect("ser");
    let opts = ImportOptions::new(TemplateFormat::BaserowJson, "sv/gpl-attempt", Some("MIT".into()));
    let err = import_template(&raw, &opts).expect_err("embedded GPL must be refused");
    assert_eq!(err.code, ErrorCode::ManifestInvalid);
    assert!(err.message.contains("commercial compliance"), "{}", err.message);
}

#[test]
fn baserow_json_converts_packs_and_verifies_end_to_end() {
    let raw = serde_json::to_vec(&baserow_crm_fixture()).expect("ser");
    let mut opts = ImportOptions::new(TemplateFormat::BaserowJson, "sv/retail-crm", Some("MIT".into()));
    opts.regions = vec!["global".into(), "cn".into()];
    opts.locales = vec!["en".into(), "zh".into()];
    opts.version = "0.2.0".into();

    let imported = import_template(&raw, &opts).expect("baserow import");
    assert_eq!(imported.form_keys, vec!["companies", "orders"]);
    assert_eq!(imported.license, "MIT");
    assert_eq!(imported.regions, vec!["global", "cn"]);
    assert_eq!(imported.locales, vec!["en", "zh"]);

    // Verify relation target resolved from `link_row_table_id: 101` -> `"companies"`.
    let orders_doc: Value = serde_json::from_slice(&imported.files["contents/forms/orders.json"]).expect("orders json");
    assert_eq!(orders_doc["schema"]["version"], "sv.form.schema.v2");
    let order_fields = orders_doc["schema"]["fields"].as_array().expect("fields");
    let customer_field = order_fields
        .iter()
        .find(|f| f["key"] == "customer")
        .expect("customer relation field");
    assert_eq!(customer_field["type"], "relation");
    assert_eq!(customer_field["relation"]["target_form_key"], "companies");
    assert_eq!(customer_field["relation"]["multiple"], false);

    let amount_field = order_fields.iter().find(|f| f["key"] == "amount").expect("amount");
    assert_eq!(amount_field["type"], "number");
    let qty_field = order_fields.iter().find(|f| f["key"] == "quantity").expect("quantity");
    assert_eq!(qty_field["type"], "integer");
    let date_field = order_fields.iter().find(|f| f["key"] == "order_date").expect("date");
    assert_eq!(date_field["type"], "date");
    let shipped_field = order_fields
        .iter()
        .find(|f| f["key"] == "shipped_at")
        .expect("datetime");
    assert_eq!(shipped_field["type"], "datetime");

    // Pack with an ephemeral Ed25519 key, unpack and verify signature!
    let key = ephemeral_key();
    let pkg_bytes = pack(imported.manifest.clone(), &imported.files, &key).expect("pack");
    let unpacked = unpack(&pkg_bytes, &Limits::default()).expect("unpack");
    let verified = unpacked.verify_with_key(&public_key(&key)).expect("verify");
    assert_eq!(verified.manifest.id, "sv/retail-crm");
    assert_eq!(verified.manifest.version, "0.2.0");
    assert_eq!(verified.manifest.license, "MIT");
    assert_eq!(verified.manifest.regions, vec!["global", "cn"]);
    assert_eq!(verified.manifest.locales, vec!["en", "zh"]);
    assert!(verified.files.contains_key("contents/forms/companies.json"));
    assert!(verified.files.contains_key("contents/forms/orders.json"));
    assert!(verified.files.contains_key("locales/en.json"));
    assert!(verified.files.contains_key("locales/zh.json"));
}

#[test]
fn xlsform_json_converts_multilingual_form_packs_and_verifies() {
    let raw = serde_json::to_vec(&xlsform_inspection_fixture()).expect("ser");
    let mut opts = ImportOptions::new(TemplateFormat::XlsFormJson, "sv/safety-inspection", Some("MIT".into()));
    opts.regions = vec!["global".into(), "eu".into()];

    let imported = import_template(&raw, &opts).expect("xlsform import");
    assert_eq!(imported.form_keys, vec!["safety_inspection", "checklist_items"]);
    assert!(imported.locales.contains(&"en".to_owned()));
    assert!(imported.locales.contains(&"zh".to_owned()));

    let main_doc: Value =
        serde_json::from_slice(&imported.files["contents/forms/safety_inspection.json"]).expect("main json");
    assert_eq!(main_doc["schema"]["version"], "sv.form.schema.v2");
    let fields = main_doc["schema"]["fields"].as_array().expect("fields");

    let severity = fields.iter().find(|f| f["key"] == "severity").expect("severity");
    assert_eq!(severity["type"], "single_select");
    assert_eq!(severity["required"], true);
    assert_eq!(severity["options"], json!(["low", "medium", "high"]));

    let hazards = fields.iter().find(|f| f["key"] == "hazards").expect("hazards");
    assert_eq!(hazards["type"], "multi_select");
    assert_eq!(hazards["options"], json!(["electrical", "chemical"]));

    let temp = fields.iter().find(|f| f["key"] == "temperature_c").expect("temp");
    assert_eq!(temp["type"], "number");
    assert_eq!(temp["visibility"]["expression"], "${severity} = 'high'");
    assert_eq!(temp["visibility"]["dialect"], "xlsform");

    let gps = fields.iter().find(|f| f["key"] == "gps_location").expect("gps");
    assert_eq!(gps["type"], "location");

    let photo = fields.iter().find(|f| f["key"] == "evidence_photo").expect("photo");
    assert_eq!(photo["type"], "image");

    let repeat_ref = fields
        .iter()
        .find(|f| f["key"] == "checklist_items")
        .expect("child_table");
    assert_eq!(repeat_ref["type"], "child_table");
    assert_eq!(repeat_ref["child_form_key"], "checklist_items");

    // Verify extracted zh locale bundle contains Chinese field and option translations!
    let zh_bundle: Value = serde_json::from_slice(&imported.files["locales/zh.json"]).expect("zh bundle");
    assert_eq!(
        zh_bundle["forms"]["safety_inspection"]["fields"]["site_code"],
        "站点编号"
    );
    assert_eq!(
        zh_bundle["forms"]["safety_inspection"]["options"]["severity"]["high"],
        "高"
    );

    // Pack and verify round-trip.
    let key = ephemeral_key();
    let pkg_bytes = pack(imported.manifest.clone(), &imported.files, &key).expect("pack");
    let unpacked = unpack(&pkg_bytes, &Limits::default()).expect("unpack");
    let verified = unpacked.verify_with_key(&public_key(&key)).expect("verify");
    assert_eq!(verified.manifest.id, "sv/safety-inspection");
    assert_eq!(verified.manifest.regions, vec!["global", "eu"]);
    assert!(verified.files.contains_key("locales/en.json"));
    assert!(verified.files.contains_key("locales/zh.json"));
}

#[test]
fn sv_pack_cli_import_template_and_pack_end_to_end() {
    let tmp = unique_temp_dir("cli");
    let input_path = tmp.join("baserow.json");
    let pkg_dir = tmp.join("pkg-dir");
    let key_path = tmp.join("publisher.key");
    let pub_path = tmp.join("publisher.pub");
    let out_svpkg = tmp.join("retail-crm.svpkg");

    fs::write(
        &input_path,
        serde_json::to_vec_pretty(&baserow_crm_fixture()).expect("ser"),
    )
    .expect("write fixture");

    let bin = env!("CARGO_BIN_EXE_sv-pack");

    // 1. Refuse GPL via CLI.
    let gpl_out = Command::new(bin)
        .args([
            "import-template",
            "--format",
            "baserow-json",
            "--input",
            input_path.to_str().expect("path"),
            "--out",
            pkg_dir.to_str().expect("path"),
            "--package-key",
            "sv/retail-crm",
            "--spdx",
            "GPL-3.0-only",
        ])
        .output()
        .expect("run sv-pack");
    assert!(!gpl_out.status.success(), "GPL must be refused by CLI");

    // 2. Import with MIT, regions global,cn, locales en,zh.
    let import_out = Command::new(bin)
        .args([
            "import-template",
            "--format",
            "baserow-json",
            "--input",
            input_path.to_str().expect("path"),
            "--out",
            pkg_dir.to_str().expect("path"),
            "--package-key",
            "sv/retail-crm",
            "--spdx",
            "MIT",
            "--regions",
            "global,cn",
            "--locales",
            "en,zh",
            "--version",
            "0.1.0",
        ])
        .output()
        .expect("run import-template");
    assert!(
        import_out.status.success(),
        "import-template failed: {}",
        String::from_utf8_lossy(&import_out.stderr)
    );
    assert!(pkg_dir.join(MANIFEST_NAME).is_file());
    assert!(pkg_dir.join("contents/forms/companies.json").is_file());
    assert!(pkg_dir.join("contents/forms/orders.json").is_file());
    assert!(pkg_dir.join("locales/en.json").is_file());
    assert!(pkg_dir.join("locales/zh.json").is_file());

    // 3. Keygen + pack + inspect via sv-pack CLI, then verify via sv_package::unpack!
    let keygen_out = Command::new(bin)
        .args(["keygen", key_path.to_str().expect("k"), pub_path.to_str().expect("p")])
        .output()
        .expect("keygen");
    assert!(
        keygen_out.status.success(),
        "keygen failed: {}",
        String::from_utf8_lossy(&keygen_out.stderr)
    );

    let pack_out = Command::new(bin)
        .args([
            "pack",
            pkg_dir.to_str().expect("d"),
            key_path.to_str().expect("k"),
            out_svpkg.to_str().expect("o"),
        ])
        .output()
        .expect("pack");
    assert!(
        pack_out.status.success(),
        "pack failed: {}",
        String::from_utf8_lossy(&pack_out.stderr)
    );

    let inspect_out = Command::new(bin)
        .args(["inspect", out_svpkg.to_str().expect("o")])
        .output()
        .expect("inspect");
    assert!(
        inspect_out.status.success(),
        "inspect failed: {}",
        String::from_utf8_lossy(&inspect_out.stderr)
    );

    let svpkg_bytes = fs::read(&out_svpkg).expect("read svpkg");
    let unpacked = unpack(&svpkg_bytes, &Limits::default()).expect("unpack");
    let pair = keypair_from_pkcs8(&fs::read(&key_path).expect("read key")).expect("pair");
    let verified = unpacked.verify_with_key(&public_key(&pair)).expect("verify");
    assert_eq!(verified.manifest.id, "sv/retail-crm");

    // Also exercise `write_package_dir` directly on XLSForm.
    let xls_dir = tmp.join("xls-dir");
    let xls_imported = import_template(
        &serde_json::to_vec(&xlsform_inspection_fixture()).expect("ser"),
        &ImportOptions::new(TemplateFormat::XlsFormJson, "sv/xls-pilot", Some("Apache-2.0".into())),
    )
    .expect("xls import");
    write_package_dir(&xls_imported, &xls_dir).expect("write xls dir");
    assert!(xls_dir.join(MANIFEST_NAME).is_file());
    assert!(xls_dir.join("locales/zh.json").is_file());

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn spdx_license_gate_blocks_bypass_via_shadowing_or_non_string_values() {
    let tables = json!([{
        "name": "Items",
        "fields": [{ "name": "Title", "type": "text" }]
    }]);

    // Empty top-level `license` must NOT shadow copyleft `spdx`.
    let empty_license_with_gpl_spdx = json!({
        "license": "",
        "spdx": "GPL-3.0-only",
        "tables": tables,
    });
    let err = import_template(
        &serde_json::to_vec(&empty_license_with_gpl_spdx).expect("ser"),
        &ImportOptions::new(TemplateFormat::BaserowJson, "sv/bypass-1", Some("MIT".into())),
    )
    .expect_err("must reject GPL in spdx even when license is empty string");
    assert_eq!(err.code, ErrorCode::ManifestInvalid);

    // Explicit `null` top-level `license` must NOT shadow copyleft `/metadata/license`.
    let null_license_with_agpl_meta = json!({
        "license": null,
        "metadata": { "license": "AGPL-3.0-only" },
        "tables": tables,
    });
    let err = import_template(
        &serde_json::to_vec(&null_license_with_agpl_meta).expect("ser"),
        &ImportOptions::new(TemplateFormat::BaserowJson, "sv/bypass-2", Some("MIT".into())),
    )
    .expect_err("must reject AGPL in metadata.license when top-level license is null");
    assert_eq!(err.code, ErrorCode::ManifestInvalid);

    // Non-string license value (object/array/number/bool) must fail closed.
    let object_license = json!({
        "license": { "id": "GPL-3.0" },
        "tables": tables,
    });
    let err = import_template(
        &serde_json::to_vec(&object_license).expect("ser"),
        &ImportOptions::new(TemplateFormat::BaserowJson, "sv/bypass-3", Some("MIT".into())),
    )
    .expect_err("must fail closed on non-string license object");
    assert_eq!(err.code, ErrorCode::ManifestInvalid);

    // Conflicting permissive licenses across metadata locations (including `/settings/spdx`) must fail.
    let conflicting_settings = json!({
        "license": "MIT",
        "settings": { "spdx": "Apache-2.0" },
        "tables": tables,
    });
    let err = import_template(
        &serde_json::to_vec(&conflicting_settings).expect("ser"),
        &ImportOptions::new(TemplateFormat::BaserowJson, "sv/bypass-4", Some("MIT".into())),
    )
    .expect_err("must reject conflicting SPDX licenses between root and settings");
    assert_eq!(err.code, ErrorCode::ManifestInvalid);

    // Copyleft hidden in `/settings/license` must fail even with `--spdx MIT`.
    let gpl_in_settings = json!({
        "settings": { "license": "GPL-3.0-only" },
        "tables": tables,
    });
    let err = import_template(
        &serde_json::to_vec(&gpl_in_settings).expect("ser"),
        &ImportOptions::new(TemplateFormat::BaserowJson, "sv/bypass-5", Some("MIT".into())),
    )
    .expect_err("must reject GPL in settings.license");
    assert_eq!(err.code, ErrorCode::ManifestInvalid);

    // Explicit null + valid matching `/metadata/spdx` still succeeds.
    let valid_fallback = json!({
        "license": null,
        "metadata": { "spdx": "MIT" },
        "tables": tables,
    });
    let ok = import_template(
        &serde_json::to_vec(&valid_fallback).expect("ser"),
        &ImportOptions::new(TemplateFormat::BaserowJson, "sv/valid-meta", Some("MIT".into())),
    )
    .expect("null license + matching metadata.spdx must succeed");
    assert_eq!(ok.license, "MIT");
}
