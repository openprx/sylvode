#![cfg(test)]

use super::*;
use axum::http::StatusCode;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use platform::config::SylvodeConfig;
use std::{collections::BTreeMap, fs, path::Path, process::Command};

const ORIGIN: &str = "https://commerce.example";

fn stage_package(dir: &Path) -> String {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/builtin/commerce");
    let manifest: Value = serde_json::from_slice(&fs::read(source.join("sv-package.json")).unwrap()).unwrap();
    let mut files = BTreeMap::new();
    for sub in ["forms", "layouts"] {
        for entry in fs::read_dir(source.join("contents").join(sub)).unwrap() {
            let file = entry.unwrap().path();
            files.insert(
                format!("contents/{sub}/{}", file.file_name().unwrap().to_str().unwrap()),
                fs::read(file).unwrap(),
            );
        }
    }
    let key = sv_package::keypair_from_pkcs8(&sv_package::generate_pkcs8().unwrap()).unwrap();
    fs::write(
        dir.join("commerce.svpkg"),
        sv_package::pack(manifest, &files, &key).unwrap(),
    )
    .unwrap();
    URL_SAFE_NO_PAD.encode(sv_package::public_key(&key))
}

fn accepted(mut answer: Answer) -> Value {
    assert_eq!(answer.code(), Some(0), "{}", answer.body);
    answer.body["data"].take()
}

async fn visitor(
    api: &Api,
    method: Method,
    path: &str,
    cookie: &mut String,
    body: Value,
    expected: StatusCode,
) -> Value {
    let req = Request::builder()
        .method(method)
        .uri(format!("/api/site/v1/shop/bindings/{path}"))
        .header(header::ORIGIN, ORIGIN)
        .header("x-sv-site", "1")
        .header(header::COOKIE, cookie.as_str())
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = api.router.clone().oneshot(req).await.unwrap();
    if let Some(value) = response.headers().get(header::SET_COOKIE) {
        *cookie = value.to_str().unwrap().split(';').next().unwrap().to_owned();
    }
    let status = response.status();
    let reply: Value =
        serde_json::from_slice(&axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap()).unwrap();
    assert_eq!(status, expected, "{path}: {reply}");
    assert_eq!(reply["code"], 0, "{path}: {reply}");
    reply["data"].clone()
}

async fn assert_stock(api: &Api, variant: &str, expected: i64) {
    let row = accepted(api.get(&format!("/api/v1/form-records/{variant}"), api.alice).await);
    assert_eq!(row["values"]["stock"]["value"], expected, "stock for {variant}");
}

async fn cancel_pending_order(api: &Api, variant: &str, address: &Value) {
    let mut cookie = String::new();
    visitor(
        api,
        Method::POST,
        "order_line/records",
        &mut cookie,
        json!({"values":{"variant":variant,"quantity":2}}),
        StatusCode::CREATED,
    )
    .await;
    let order = visitor(
        api,
        Method::POST,
        "order/records",
        &mut cookie,
        json!({"values":{"address":address}}),
        StatusCode::CREATED,
    )
    .await;
    assert_eq!(order["values"]["status"], "pending");
    let path = format!("order/records/{}", order["id"].as_str().unwrap());
    let pay = format!("{path}/fields/payment/payment");
    let intent = visitor(
        api,
        Method::POST,
        &format!("{pay}/start"),
        &mut cookie,
        json!({}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(intent["status"], "pending");
    assert_stock(api, variant, 1).await;

    let cancelled = visitor(
        api,
        Method::POST,
        &format!("{path}/transitions/cancel"),
        &mut cookie,
        json!({}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(cancelled["values"]["status"], "cancelled");
    assert_stock(api, variant, 3).await;

    let late = visitor(
        api,
        Method::POST,
        &format!("{pay}/mock"),
        &mut cookie,
        json!({"outcome":"success"}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(late["status"], "failed");
    let stored = visitor(api, Method::GET, &path, &mut cookie, Value::Null, StatusCode::OK).await;
    assert_eq!(stored["values"]["status"], "cancelled");
    assert_stock(api, variant, 3).await;
}

async fn checkout(api: &Api) {
    let project = accepted(
        api.post(
            &format!("/api/v1/workspaces/{}/projects", api.ws),
            api.alice,
            json!({"key":"SHOP","name":"shop","template_package":"sv/commerce"}),
        )
        .await,
    );
    let base = format!("/api/v1/projects/{}", project["id"].as_str().unwrap());
    let forms = accepted(api.get(&format!("{base}/forms"), api.alice).await);
    let ids: BTreeMap<_, _> = forms["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|form| (form["key"].as_str().unwrap(), form["id"].as_str().unwrap()))
        .collect();
    assert_eq!(ids.len(), 6);
    // Installing `sv/commerce` automatically provisions all 6 site_bindings on the installation's site.
    let project_sites = accepted(api.get(&format!("{base}/sites"), api.alice).await);
    let installed_site = project_sites["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["installation"]["package_key"] == "sv/commerce")
        .expect("commerce installation site");
    let installed_bindings = accepted(
        api.get(
            &format!("/api/v1/sites/{}/bindings", installed_site["id"].as_str().unwrap()),
            api.alice,
        )
        .await,
    );
    let binding_keys: Vec<&str> = installed_bindings["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["binding_key"].as_str().unwrap())
        .collect();
    assert_eq!(
        binding_keys,
        [
            "category",
            "order",
            "order_line",
            "product",
            "shipment_event",
            "variant"
        ]
    );
    let site = accepted(
        api.post(
            &format!("{base}/sites"),
            api.alice,
            json!({"slug":"shop","title":"Shop"}),
        )
        .await,
    );
    let settings = format!("/api/v1/sites/{}", site["id"].as_str().unwrap());
    accepted(
        api.put(
            &format!("{settings}/settings"),
            api.alice,
            json!({"allowed_origin":ORIGIN}),
        )
        .await,
    );
    for (key, projection) in [
        ("category", json!({"read":{"scope":"public","fields":["title"]}})),
        (
            "product",
            json!({"read":{"scope":"public","fields":["title","active","category"],"where":"record.active == true"}}),
        ),
        (
            "variant",
            json!({"read":{"scope":"public","fields":["product","price","stock","title"]}}),
        ),
        (
            "order_line",
            json!({"read":{"scope":"own","fields":["quantity","variant","order","unit_price","line_total"]},"submit":{"fields":["quantity","variant","order"]}}),
        ),
        (
            "order",
            json!({"read":{"scope":"own","fields":["lines","total","status","payment","address","shipping_fee"]},"submit":{"fields":["address","status"]}}),
        ),
    ] {
        accepted(
            api.post(
                &format!("{settings}/bindings/{key}"),
                api.alice,
                json!({"form_id":ids[key],"projection":{"visitor":projection}}),
            )
            .await,
        );
    }
    accepted(api.post(&format!("{settings}/publish"), api.alice, json!({})).await);
    let create = |form: &str, values: Value| {
        let path = format!("/api/v1/forms/{}/records", ids[form]);
        async move { accepted(api.post(&path, api.alice, json!({"values":values})).await)["id"].clone() }
    };
    let category = create("category", json!({"title":"Fruit"})).await;
    let product = create(
        "product",
        json!({"title":"Apple","category":category,"price":"4.00","active":true}),
    )
    .await;
    let mut variants = Vec::new();
    let mut lines = Vec::new();
    let mut cookie = String::new();
    for name in ["Small", "Large"] {
        let id = create(
            "variant",
            json!({"product":product,"title":name,"price":"4.00","stock":5}),
        )
        .await;
        let line = visitor(
            api,
            Method::POST,
            "order_line/records",
            &mut cookie,
            json!({"values":{"variant":id,"quantity":2}}),
            StatusCode::CREATED,
        )
        .await;
        assert!(!cookie.is_empty());
        lines.push(line["id"].clone());
        variants.push(id);
    }
    let address = json!({"recipient":"Buyer","phone":"5550100","line1":"1 Market St","city":"Su","region":"JS","postcode":"215000","country":"CN"});
    let order = visitor(
        api,
        Method::POST,
        "order/records",
        &mut cookie,
        json!({"values":{"address":address}}),
        StatusCode::CREATED,
    )
    .await;
    let id = order["id"].as_str().unwrap();
    let path = format!("order/records/{id}");
    for line in lines {
        let row = visitor(
            api,
            Method::GET,
            &format!("order_line/records/{}", line.as_str().unwrap()),
            &mut cookie,
            Value::Null,
            StatusCode::OK,
        )
        .await;
        assert_eq!(row["values"]["order"]["id"], id);
    }
    let pay = format!("{path}/fields/payment/payment");
    visitor(
        api,
        Method::POST,
        &format!("{pay}/start"),
        &mut cookie,
        json!({}),
        StatusCode::OK,
    )
    .await;
    for _ in 0..2 {
        visitor(
            api,
            Method::POST,
            &format!("{pay}/mock"),
            &mut cookie,
            json!({"outcome":"success"}),
            StatusCode::OK,
        )
        .await;
    }
    let row = visitor(api, Method::GET, &path, &mut cookie, Value::Null, StatusCode::OK).await;
    assert_eq!(row["values"]["status"], "paid");
    assert_eq!(row["values"]["total"], "16.00");
    for variant in &variants {
        assert_stock(api, variant.as_str().unwrap(), 3).await;
    }
    cancel_pending_order(api, variants[0].as_str().unwrap(), &address).await;
}

#[allow(clippy::print_stderr, reason = "distinguish a skipped database test from a checkout")]
#[tokio::test]
async fn commerce_package_checkout() {
    if std::env::var_os("SYLVODE_TEST_DATABASE_URL").is_none() {
        eprintln!("skipped: SYLVODE_TEST_DATABASE_URL is not set");
        return;
    }
    // Runtime configuration is installed once per process. Keep mock payments and the
    // throw-away publisher private to this test, even when the other router tests run beside it.
    let Ok(dir) = std::env::var("SV_COMMERCE_TEST_DIR") else {
        let dir = std::env::temp_dir().join(format!("commerce-test-{}", Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        let name = std::thread::current().name().unwrap().to_owned();
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name, "--nocapture"])
            .env("SV_COMMERCE_TEST_DIR", &dir)
            .status();
        fs::remove_dir_all(dir).unwrap();
        assert!(status.unwrap().success());
        return;
    };
    let dir = Path::new(&dir);
    let public = stage_package(dir);
    let mut config = SylvodeConfig::parse("[forms]\nmock_payments = true", &dir.join("settings.toml")).unwrap();
    config.packages.builtin_dir = Some(dir.to_owned());
    config.packages.builtin_public_key = Some(public);
    config.storage.dir = dir.join("storage");
    api::config::install(&config).unwrap();
    let api = Api::new("commerce_package").await.unwrap();
    api::packages::boot::sync_builtin(&api.db, &config.packages)
        .await
        .unwrap();
    checkout(&api).await;
    api.finish().await;
}
