#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::collections::BTreeMap;

use serde_json::{Value, json};
use sv_package::{
    ErrorCode, ISO4217_CURRENCIES, Limits, MAX_CONFIG_SCHEMA_BYTES, MAX_EGRESS_RULES, MAX_JOBS, MAX_PROVIDERS,
    MAX_SECRETS, is_valid_egress_host, is_valid_http_header_name, is_valid_iso4217_currency, is_valid_secret_key,
    keypair_from_pkcs8, pack, unpack,
};

type Fixture = (Value, BTreeMap<String, Vec<u8>>);

fn key() -> ring::signature::Ed25519KeyPair {
    let pkcs8 = sv_package::generate_pkcs8().expect("keygen");
    keypair_from_pkcs8(&pkcs8).expect("pair")
}

fn code<T>(r: Result<T, sv_package::PackageError>) -> ErrorCode {
    r.err().expect("must fail").code
}

fn stub_wasm() -> Vec<u8> {
    // Minimal valid WebAssembly component header bytes (version 0x0d, layer 0x01).
    vec![0x00, 0x61, 0x73, 0x6d, 0x0d, 0x00, 0x01, 0x00]
}

fn stripe_fixture() -> (Value, BTreeMap<String, Vec<u8>>) {
    let manifest = json!({
        "schema": "sv.package.v1",
        "kind": "plugin",
        "id": "sv/pay-stripe",
        "version": "1.0.0",
        "publisher": {"id": "sv", "key_id": "ed25519:00000000000000000000000000000000"},
        "sv": {"min": "0.6.0"},
        "wit": "sv:plugin@4.0.0",
        "summary": {
            "en": "Stripe payment gateway connector",
            "zh-Hans": "Stripe 支付网关插件"
        },
        "license": "Apache-2.0",
        "regions": ["global", "na", "eu"],
        "locales": ["en", "zh-Hans", "fr", "de", "ja"],
        "egress": [
            {
                "host": "api.stripe.com",
                "scheme": "https",
                "methods": ["GET", "POST"],
                "path_prefixes": ["/v1/payment_intents", "/v1/refunds", "/v1/balance_transactions"]
            }
        ],
        "config_schema": {
            "type": "object",
            "properties": {
                "capture_method": {
                    "type": "string",
                    "enum": ["automatic", "manual"]
                },
                "statement_descriptor": {
                    "type": "string",
                    "maxLength": 22
                },
                "webhook_tolerance_secs": {
                    "type": "integer",
                    "minimum": 30,
                    "maximum": 600
                }
            },
            "required": ["capture_method"]
        },
        "secrets": [
            {
                "key": "stripe_secret_key",
                "label": {"en": "Stripe Secret API Key", "zh-Hans": "Stripe 密钥"},
                "required": true,
                "inject_only": true
            },
            {
                "key": "stripe_webhook_secret",
                "label": {"en": "Webhook Signing Secret", "zh-Hans": "Webhook 签名密钥"},
                "required": true,
                "inject_only": false
            }
        ],
        "jobs": [
            {
                "key": "reconcile_settlement",
                "event_types": ["payment.intent.succeeded", "payment.refund.created"],
                "timeout_ms": 15000,
                "component": "contents/stripe_job.wasm"
            }
        ],
        "providers": [
            {
                "key": "stripe_balance",
                "label": {"en": "Stripe Balance Summary", "zh-Hans": "Stripe 余额概览"},
                "cache_ttl_secs": 60,
                "component": "contents/stripe_provider.wasm"
            }
        ],
        "payment_provider": {
            "provider_key": "stripe",
            "supported_currencies": ["USD", "EUR", "GBP", "CAD", "AUD", "JPY", "SGD"],
            "supported_regions": ["global", "na", "eu"],
            "webhook_signature_header": "Stripe-Signature",
            "component": "contents/pay_stripe.wasm"
        }
    });
    let contents = BTreeMap::from([
        ("contents/pay_stripe.wasm".to_owned(), stub_wasm()),
        ("contents/stripe_job.wasm".to_owned(), stub_wasm()),
        ("contents/stripe_provider.wasm".to_owned(), stub_wasm()),
    ]);
    (manifest, contents)
}

fn adyen_fixture() -> (Value, BTreeMap<String, Vec<u8>>) {
    let manifest = json!({
        "schema": "sv.package.v1",
        "kind": "plugin",
        "id": "sv/pay-adyen",
        "version": "1.0.0",
        "publisher": {"id": "sv", "key_id": "ed25519:00000000000000000000000000000000"},
        "sv": {"min": "0.6.0"},
        "wit": "sv:plugin@4.0.0",
        "summary": {
            "en": "Adyen payment gateway connector",
            "de": "Adyen Zahlungs-Gateway"
        },
        "license": "Apache-2.0",
        "regions": ["eu", "global"],
        "locales": ["en", "de", "fr", "nl"],
        "egress": [
            {
                "host": "checkout-test.adyen.com",
                "scheme": "https",
                "methods": ["POST"],
                "path_prefixes": ["/v71/sessions", "/v71/payments"]
            },
            {
                "host": "checkout-live.adyen.com",
                "scheme": "https",
                "methods": ["POST"],
                "path_prefixes": ["/v71/sessions", "/v71/payments"]
            }
        ],
        "config_schema": {
            "type": "object",
            "properties": {
                "merchant_account": {"type": "string"},
                "environment": {"type": "string", "enum": ["test", "live"]}
            },
            "required": ["merchant_account", "environment"]
        },
        "secrets": [
            {
                "key": "adyen_api_key",
                "label": {"en": "Adyen Checkout API Key"},
                "required": true,
                "inject_only": true
            },
            {
                "key": "adyen_hmac_key",
                "label": {"en": "Adyen Webhook HMAC Key"},
                "required": true,
                "inject_only": false
            }
        ],
        "payment_provider": {
            "provider_key": "adyen",
            "supported_currencies": ["EUR", "USD", "GBP", "CHF", "SEK", "PLN", "DKK"],
            "supported_regions": ["eu", "global"],
            "webhook_signature_header": "X-Adyen-Hmac-Signature",
            "component": "contents/pay_adyen.wasm"
        }
    });
    let contents = BTreeMap::from([("contents/pay_adyen.wasm".to_owned(), stub_wasm())]);
    (manifest, contents)
}

fn wechat_fixture() -> (Value, BTreeMap<String, Vec<u8>>) {
    let manifest = json!({
        "schema": "sv.package.v1",
        "kind": "plugin",
        "id": "sv/pay-wechat",
        "version": "1.0.0",
        "publisher": {"id": "sv", "key_id": "ed25519:00000000000000000000000000000000"},
        "sv": {"min": "0.6.0"},
        "wit": "sv:plugin@4.0.0",
        "summary": {
            "en": "WeChat Pay v3 gateway connector",
            "zh-CN": "微信支付 v3 网关插件"
        },
        "license": "Apache-2.0",
        "regions": ["cn"],
        "locales": ["en", "zh-CN"],
        "egress": [
            {
                "host": "api.mch.weixin.qq.com",
                "scheme": "https",
                "methods": ["GET", "POST"],
                "path_prefixes": ["/v3/pay/transactions", "/v3/refund/domestic/refunds"]
            }
        ],
        "config_schema": {
            "type": "object",
            "properties": {
                "mch_id": {"type": "string"},
                "app_id": {"type": "string"},
                "cert_serial_no": {"type": "string"}
            },
            "required": ["mch_id", "app_id", "cert_serial_no"]
        },
        "secrets": [
            {
                "key": "wechat_mch_private_key",
                "label": {"en": "Merchant Private Key (PEM)", "zh-CN": "商户私钥"},
                "required": true,
                "inject_only": true
            },
            {
                "key": "wechat_apiv3_key",
                "label": {"en": "APIv3 AEAD Key", "zh-CN": "APIv3 密钥"},
                "required": true,
                "inject_only": false
            }
        ],
        "payment_provider": {
            "provider_key": "wechat",
            "supported_currencies": ["CNY"],
            "supported_regions": ["cn"],
            "webhook_signature_header": "Wechatpay-Signature",
            "component": "contents/pay_wechat.wasm"
        }
    });
    let contents = BTreeMap::from([("contents/pay_wechat.wasm".to_owned(), stub_wasm())]);
    (manifest, contents)
}

fn alipay_fixture() -> (Value, BTreeMap<String, Vec<u8>>) {
    let manifest = json!({
        "schema": "sv.package.v1",
        "kind": "plugin",
        "id": "sv/pay-alipay",
        "version": "1.0.0",
        "publisher": {"id": "sv", "key_id": "ed25519:00000000000000000000000000000000"},
        "sv": {"min": "0.6.0"},
        "wit": "sv:plugin@4.0.0",
        "summary": {
            "en": "Alipay OpenAPI gateway connector",
            "zh-CN": "支付宝 OpenAPI 网关插件"
        },
        "license": "Apache-2.0",
        "regions": ["cn"],
        "locales": ["en", "zh-CN"],
        "egress": [
            {
                "host": "openapi.alipay.com",
                "scheme": "https",
                "methods": ["POST"],
                "path_prefixes": ["/gateway.do", "/v3/alipay/trade"]
            }
        ],
        "config_schema": {
            "type": "object",
            "properties": {
                "app_id": {"type": "string"},
                "sign_type": {"type": "string", "enum": ["RSA2"]}
            },
            "required": ["app_id", "sign_type"]
        },
        "secrets": [
            {
                "key": "alipay_app_private_key",
                "label": {"en": "Alipay App Private Key", "zh-CN": "应用私钥"},
                "required": true,
                "inject_only": true
            },
            {
                "key": "alipay_public_key",
                "label": {"en": "Alipay Public Key", "zh-CN": "支付宝公钥"},
                "required": true,
                "inject_only": false
            }
        ],
        "payment_provider": {
            "provider_key": "alipay",
            "supported_currencies": ["CNY", "HKD"],
            "supported_regions": ["cn"],
            "webhook_signature_header": "Alipay-Signature",
            "component": "contents/pay_alipay.wasm"
        }
    });
    let contents = BTreeMap::from([("contents/pay_alipay.wasm".to_owned(), stub_wasm())]);
    (manifest, contents)
}

#[test]
fn reference_payment_gateways_pack_sign_unpack_and_verify() {
    let fixtures: [(&str, Fixture, &str, &[&str]); 4] = [
        ("sv/pay-stripe", stripe_fixture(), "stripe", &["api.stripe.com"]),
        (
            "sv/pay-adyen",
            adyen_fixture(),
            "adyen",
            &["checkout-test.adyen.com", "checkout-live.adyen.com"],
        ),
        ("sv/pay-wechat", wechat_fixture(), "wechat", &["api.mch.weixin.qq.com"]),
        ("sv/pay-alipay", alipay_fixture(), "alipay", &["openapi.alipay.com"]),
    ];

    for (expected_id, (manifest, contents), expected_provider, expected_hosts) in fixtures {
        let k = key();
        let bytes = pack(manifest, &contents, &k).unwrap_or_else(|e| panic!("{expected_id} pack failed: {e}"));
        let unverified = unpack(&bytes, &Limits::default()).expect("unpack");
        let verified = unverified
            .verify_with_key(&sv_package::public_key(&k))
            .expect("Ed25519 verify");

        assert_eq!(verified.manifest.id, expected_id);
        assert!(verified.manifest.computed_custom_code());
        assert!(verified.carries_custom_code());
        assert!(verified.digest.starts_with("sha256:"));

        let provider = verified
            .manifest
            .payment_provider
            .as_ref()
            .expect("payment_provider present");
        assert_eq!(provider.provider_key, expected_provider);
        assert!(!provider.supported_currencies.is_empty());
        assert!(!provider.supported_regions.is_empty());
        assert!(is_valid_http_header_name(&provider.webhook_signature_header));

        let actual_hosts: Vec<&str> = verified.manifest.egress.iter().map(|e| e.host.as_str()).collect();
        assert_eq!(actual_hosts, expected_hosts);
        assert!(verified.manifest.egress.iter().all(|e| e.scheme == "https"));
        assert!(verified.manifest.config_schema.is_some());
        assert!(!verified.manifest.secrets.is_empty());
    }
}

#[test]
fn egress_rejects_wildcards_http_ips_localhost_and_internal_hosts() {
    let (base, contents) = stripe_fixture();
    let check_bad = |mutate: &dyn Fn(&mut Value)| {
        let mut m = base.clone();
        mutate(&mut m);
        assert_eq!(code(pack(m, &contents, &key())), ErrorCode::ManifestInvalid);
    };

    let private_10 = std::net::Ipv4Addr::new(10, 0, 0, 1).to_string();
    let private_192 = std::net::Ipv4Addr::new(192, 168, 1, 1).to_string();
    for bad_host in [
        "*.stripe.com",
        "*",
        "api.*.com",
        "127.0.0.1",
        "169.254.169.254",
        private_10.as_str(),
        private_192.as_str(),
        "8.8.8.8",
        "::1",
        "[::1]",
        "0177.0.0.1",
        "2130706433",
        "localhost",
        "api.localhost",
        "service.local",
        "metadata.google.internal",
        "db.localdomain",
        "router.home.arpa",
        "foo.invalid",
        "API.STRIPE.COM",
        "api.stripe.com.",
        ".api.stripe.com",
        "api.stripe.com:443",
        "https://api.stripe.com",
        "-bad.stripe.com",
        "bad-.stripe.com",
        "singlelabel",
        "",
    ] {
        assert!(!is_valid_egress_host(bad_host), "host must be rejected: {bad_host}");
        check_bad(&|m| m["egress"][0]["host"] = json!(bad_host));
    }

    // Valid punycode TLD & multi-label public host pass.
    assert!(is_valid_egress_host("api.stripe.com"));
    assert!(is_valid_egress_host("pay.example.xn--fiqs8s"));

    // Scheme must be strictly lowercase `https`.
    for bad_scheme in ["http", "HTTPS", "ftp", "ws", "wss", ""] {
        check_bad(&|m| m["egress"][0]["scheme"] = json!(bad_scheme));
    }

    // Duplicate hosts rejected.
    check_bad(&|m| {
        let dup = m["egress"][0].clone();
        m["egress"].as_array_mut().unwrap().push(dup);
    });

    // Exceeding MAX_EGRESS_RULES (16) rejected; exactly 16 passes.
    let mut at_limit = base.clone();
    at_limit["egress"] = Value::Array(
        (0..MAX_EGRESS_RULES)
            .map(|i| json!({"host": format!("api{i}.stripe.com"), "scheme": "https"}))
            .collect(),
    );
    assert!(pack(at_limit, &contents, &key()).is_ok());

    check_bad(&|m| {
        m["egress"] = Value::Array(
            (0..=MAX_EGRESS_RULES)
                .map(|i| json!({"host": format!("api{i}.stripe.com"), "scheme": "https"}))
                .collect(),
        );
    });

    // Bad HTTP methods and path_prefixes rejected.
    for bad_method in ["get", "TRACE", "CONNECT", "OPTIONS", ""] {
        check_bad(&|m| m["egress"][0]["methods"] = json!([bad_method]));
    }
    check_bad(&|m| m["egress"][0]["methods"] = json!(["POST", "POST"]));
    for bad_prefix in ["v1/pay", "/v1/../secret", "/v1//pay", "/v1/pay?a=1", "/v1/pay#frag", ""] {
        check_bad(&|m| m["egress"][0]["path_prefixes"] = json!([bad_prefix]));
    }
    check_bad(&|m| m["egress"][0]["path_prefixes"] = json!(["/v1", "/v1"]));
}

#[test]
fn secrets_validation_enforces_strict_keys_and_limits() {
    let (base, contents) = stripe_fixture();
    let check_bad = |mutate: &dyn Fn(&mut Value)| {
        let mut m = base.clone();
        mutate(&mut m);
        assert_eq!(code(pack(m, &contents, &key())), ErrorCode::ManifestInvalid);
    };

    for bad_key in [
        "",
        "a",
        "1secret",
        "_secret",
        "Secret_Key",
        "secret-key",
        "secret.key",
        &"a".repeat(49),
    ] {
        assert!(!is_valid_secret_key(bad_key), "secret key must fail: {bad_key}");
        check_bad(&|m| m["secrets"][0]["key"] = json!(bad_key));
    }
    assert!(is_valid_secret_key("ab"));
    assert!(is_valid_secret_key(&"a".repeat(48)));

    // Duplicate secret key rejected.
    check_bad(&|m| {
        m["secrets"][1]["key"] = m["secrets"][0]["key"].clone();
    });

    // Missing `en` label rejected.
    check_bad(&|m| m["secrets"][0]["label"] = json!({"zh-CN": "密钥"}));

    // Default `inject_only` is true when omitted.
    let mut omitted = base.clone();
    omitted["secrets"][0].as_object_mut().unwrap().remove("inject_only");
    let packed = pack(omitted, &contents, &key()).expect("pack with default inject_only");
    let unpacked = unpack(&packed, &Limits::default()).expect("unpack");
    assert!(unpacked.manifest.secrets[0].inject_only);

    // Exactly MAX_SECRETS passes, MAX_SECRETS + 1 fails.
    let mut at_limit = base.clone();
    at_limit["secrets"] = Value::Array(
        (0..MAX_SECRETS)
            .map(|i| json!({"key": format!("secret_key_{i}"), "label": {"en": format!("Secret {i}")}}))
            .collect(),
    );
    assert!(pack(at_limit, &contents, &key()).is_ok());

    check_bad(&|m| {
        m["secrets"] = Value::Array(
            (0..=MAX_SECRETS)
                .map(|i| json!({"key": format!("secret_key_{i}"), "label": {"en": format!("Secret {i}")}}))
                .collect(),
        );
    });
}

#[test]
fn config_schema_enforces_object_depth_size_and_prototype_safety() {
    let (base, contents) = stripe_fixture();
    let check_bad = |mutate: &dyn Fn(&mut Value)| {
        let mut m = base.clone();
        mutate(&mut m);
        assert_eq!(code(pack(m, &contents, &key())), ErrorCode::ManifestInvalid);
    };

    // Non-object config_schema rejected.
    check_bad(&|m| m["config_schema"] = json!(["not", "an", "object"]));
    check_bad(&|m| m["config_schema"] = json!("string"));

    // Root `type` other than `object` rejected.
    check_bad(&|m| m["config_schema"] = json!({"type": "array"}));

    // Depth 8 passes; depth 9 rejected.
    let mut depth8 = base.clone();
    depth8["config_schema"] = json!({"a": {"b": {"c": {"d": {"e": {"f": {"g": {"h": "ok"}}}}}}}});
    assert!(pack(depth8, &contents, &key()).is_ok());

    check_bad(&|m| {
        m["config_schema"] = json!({"a": {"b": {"c": {"d": {"e": {"f": {"g": {"h": {"i": "too_deep"}}}}}}}}});
    });

    // Prototype pollution keys rejected.
    for proto in ["__proto__", "constructor", "prototype"] {
        check_bad(&|m| m["config_schema"] = json!({"type": "object", "properties": {proto: {"type": "string"}}}));
    }

    // Exceeding 64 KiB rejected.
    check_bad(&|m| {
        let mut props = serde_json::Map::new();
        let chunk = "x".repeat(1024);
        for i in 0..(MAX_CONFIG_SCHEMA_BYTES / 1024 + 2) {
            props.insert(format!("field_{i}"), json!({"type": "string", "description": chunk}));
        }
        m["config_schema"] = json!({"type": "object", "properties": props});
    });
}

#[test]
fn jobs_and_providers_validation_enforces_bounds_and_uniqueness() {
    let (base, contents) = stripe_fixture();
    let check_bad = |mutate: &dyn Fn(&mut Value)| {
        let mut m = base.clone();
        mutate(&mut m);
        assert_eq!(code(pack(m, &contents, &key())), ErrorCode::ManifestInvalid);
    };

    // Jobs: empty events, wildcard events, bad timeout, duplicate key, >16 jobs, world conflict.
    check_bad(&|m| m["jobs"][0]["event_types"] = json!([]));
    check_bad(&|m| m["jobs"][0]["event_types"] = json!(["payment.*"]));
    check_bad(&|m| m["jobs"][0]["event_types"] = json!(["single"]));
    check_bad(&|m| m["jobs"][0]["event_types"] = json!(["payment.paid", "payment.paid"]));
    check_bad(&|m| m["jobs"][0]["timeout_ms"] = json!(0));
    check_bad(&|m| m["jobs"][0]["timeout_ms"] = json!(99));
    check_bad(&|m| m["jobs"][0]["timeout_ms"] = json!(300_001));
    check_bad(&|m| {
        let dup = m["jobs"][0].clone();
        m["jobs"].as_array_mut().unwrap().push(dup);
    });
    check_bad(&|m| {
        m["jobs"] = Value::Array(
            (0..=MAX_JOBS)
                .map(|i| json!({"key": format!("job_{i}"), "event_types": ["order.created"], "timeout_ms": 5000}))
                .collect(),
        );
    });
    // Component serving both `payment-gateway` and `job` is rejected.
    check_bad(&|m| m["jobs"][0]["component"] = json!("contents/pay_stripe.wasm"));

    // Providers: TTL boundary checks (5 and 3600 pass; 0, 4, 3601 fail).
    let mut min_ttl = base.clone();
    min_ttl["providers"][0]["cache_ttl_secs"] = json!(5);
    assert!(pack(min_ttl, &contents, &key()).is_ok());

    let mut max_ttl = base.clone();
    max_ttl["providers"][0]["cache_ttl_secs"] = json!(3600);
    assert!(pack(max_ttl, &contents, &key()).is_ok());

    for bad_ttl in [0, 4, 3601, 86_400] {
        check_bad(&|m| m["providers"][0]["cache_ttl_secs"] = json!(bad_ttl));
    }
    check_bad(&|m| m["providers"][0]["label"] = json!({"ja": "残高"}));
    check_bad(&|m| {
        let dup = m["providers"][0].clone();
        m["providers"].as_array_mut().unwrap().push(dup);
    });
    check_bad(&|m| {
        m["providers"] = Value::Array(
            (0..=MAX_PROVIDERS)
                .map(|i| {
                    json!({
                        "key": format!("prov_{i}"),
                        "label": {"en": format!("Provider {i}")},
                        "cache_ttl_secs": 30
                    })
                })
                .collect(),
        );
    });
    // Component serving both `payment-gateway` and `provider` is rejected.
    check_bad(&|m| m["providers"][0]["component"] = json!("contents/pay_stripe.wasm"));
}

#[test]
fn payment_provider_rejects_invalid_currencies_regions_keys_and_headers() {
    let (base, contents) = stripe_fixture();
    let check_bad = |mutate: &dyn Fn(&mut Value)| {
        let mut m = base.clone();
        mutate(&mut m);
        assert_eq!(code(pack(m, &contents, &key())), ErrorCode::ManifestInvalid);
    };

    // ISO-4217 table invariants: strictly sorted and 3 uppercase ASCII letters.
    assert!(ISO4217_CURRENCIES.windows(2).all(|w| w[0] < w[1]));
    assert!(
        ISO4217_CURRENCIES
            .iter()
            .all(|c| c.len() == 3 && c.bytes().all(|b| b.is_ascii_uppercase()))
    );

    for bad_currency in ["usd", "US", "USDT", "123", "ZZZ", "XXX", "XTS", "BTC", ""] {
        assert!(
            !is_valid_iso4217_currency(bad_currency),
            "currency must be rejected: {bad_currency}"
        );
        check_bad(&|m| m["payment_provider"]["supported_currencies"] = json!([bad_currency]));
    }
    // Empty and duplicate currencies rejected.
    check_bad(&|m| m["payment_provider"]["supported_currencies"] = json!([]));
    check_bad(&|m| m["payment_provider"]["supported_currencies"] = json!(["USD", "USD"]));

    // Bad provider_key rejected.
    for bad_key in ["", "s", "Stripe", "pay-stripe", "1pay", &"a".repeat(33)] {
        check_bad(&|m| m["payment_provider"]["provider_key"] = json!(bad_key));
    }

    // Bad regions rejected.
    check_bad(&|m| m["payment_provider"]["supported_regions"] = json!([]));
    check_bad(&|m| m["payment_provider"]["supported_regions"] = json!(["mars"]));
    check_bad(&|m| m["payment_provider"]["supported_regions"] = json!(["eu", "eu"]));

    // Bad webhook_signature_header rejected.
    for bad_header in ["", "Bad Header", "X-Sig:evil", "-Leading", "Trailing-", "X_Under"] {
        check_bad(&|m| m["payment_provider"]["webhook_signature_header"] = json!(bad_header));
    }

    // Missing component in files rejected.
    check_bad(&|m| m["payment_provider"]["component"] = json!("contents/missing.wasm"));

    // Missing `wit` rejected for payment plugin.
    check_bad(&|m| {
        m.as_object_mut().unwrap().remove("wit");
    });
}

#[test]
fn templates_refuse_external_connectivity_and_payment_fields() {
    let form_template = || {
        json!({
            "schema": "sv.package.v1",
            "kind": "form-template",
            "id": "sv/sample-form",
            "version": "1.0.0",
            "publisher": {"id": "sv", "key_id": "ed25519:00000000000000000000000000000000"},
            "sv": {"min": "0.6.0"},
            "summary": {"en": "Sample form"},
            "license": "Apache-2.0",
            "binds": {"main": {"kind": "form", "create_from": "contents/forms/main.json"}}
        })
    };
    let form_contents = BTreeMap::from([("contents/forms/main.json".to_owned(), b"{\"key\":\"main\"}".to_vec())]);
    assert!(pack(form_template(), &form_contents, &key()).is_ok());

    let mut with_egress = form_template();
    with_egress["egress"] = json!([{"host": "api.stripe.com", "scheme": "https"}]);
    assert_eq!(
        code(pack(with_egress, &form_contents, &key())),
        ErrorCode::ManifestInvalid
    );

    let mut with_secret = form_template();
    with_secret["secrets"] = json!([{"key": "api_key", "label": {"en": "Key"}}]);
    assert_eq!(
        code(pack(with_secret, &form_contents, &key())),
        ErrorCode::ManifestInvalid
    );

    let mut with_config = form_template();
    with_config["config_schema"] = json!({"type": "object"});
    assert_eq!(
        code(pack(with_config, &form_contents, &key())),
        ErrorCode::ManifestInvalid
    );
}

#[test]
fn wit_v4_defines_external_connectivity_and_payment_gateway_contracts() {
    let wit_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../wit/sv-plugin.wit");
    let wit = std::fs::read_to_string(&wit_path).expect("read wit/sv-plugin.wit");
    for needle in [
        "package sv:plugin@4.0.0;",
        "interface config",
        "get: func(key: string) -> option<string>;",
        "get-all: func() -> string;",
        "interface secrets",
        "has: func(key: string) -> bool;",
        "interface http",
        "record http-request",
        "secret-injections: list<tuple<string, string>>",
        "record http-response",
        "send: func(req: http-request) -> result<http-response, string>;",
        "world job",
        "export handle-event: func(event-json: string) -> result<string, string>;",
        "world provider",
        "export query: func(query-json: string) -> result<string, string>;",
        "world payment-gateway",
        "export create-intent: func(input-json: string) -> result<string, string>;",
        "export verify-webhook: func(headers-json: string, body: list<u8>) -> result<string, string>;",
    ] {
        assert!(wit.contains(needle), "wit/sv-plugin.wit missing `{needle}`");
    }
}
