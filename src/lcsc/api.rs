use std::time::Duration;

use reqwest::Client;
use serde_json::Value;

use crate::error::{AppError, Result};
use crate::lcsc::{LcscBomProduct, LcscProduct, LcscProperty};

const PRODUCT_DETAIL_BASE: &str = "https://www.lcsc.com/product-detail";
const BOM_PRODUCT_DETAIL_API: &str = "https://wmsc.lcsc.com/ftps/wm/product/detail";
const MAX_REQUEST_ATTEMPTS: usize = 3;
const OPTIONAL_METADATA_TIMEOUT: Duration = Duration::from_secs(5);
const CATEGORY_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone)]
pub struct LcscClient {
    client: Client,
}

impl LcscClient {
    pub fn new() -> Self {
        let client = Client::builder()
            .user_agent(format!(
                "seex/{} (+https://github.com/kurveno/seex)",
                env!("CARGO_PKG_VERSION")
            ))
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(35))
            .build()
            .expect("failed to build reqwest client");
        Self { client }
    }

    pub async fn product_detail(&self, lcsc_id: &str) -> Result<LcscProduct> {
        let id = lcsc_id.trim();
        if id.is_empty() {
            return Err(AppError::Other(
                "missing LCSC ID for English metadata".to_string(),
            ));
        }
        let url = format!("{PRODUCT_DETAIL_BASE}/{id}.html");
        let html = self
            .client
            .get(&url)
            .send()
            .await?
            .error_for_status()?
            .text()
            .await?;
        parse_product_json_ld(&html).ok_or_else(|| {
            AppError::InvalidResponse(format!("LCSC English product metadata not found for {id}"))
        })
    }

    /// The LCSC catalogue category ("Relays/Signal Relays", ...). It decides which
    /// library a part goes to, so a slow page gets more time and a second try.
    pub async fn product_category(&self, lcsc_id: &str) -> Option<String> {
        for _ in 0..2 {
            match tokio::time::timeout(CATEGORY_TIMEOUT, self.product_detail(lcsc_id)).await {
                Ok(Ok(product)) => return product.category,
                Ok(Err(AppError::InvalidResponse(_))) => return None,
                _ => {}
            }
        }
        None
    }

    pub async fn product_detail_optional(&self, lcsc_id: &str) -> Option<LcscProduct> {
        match tokio::time::timeout(OPTIONAL_METADATA_TIMEOUT, self.product_detail(lcsc_id)).await {
            Ok(Ok(product)) => Some(product),
            Ok(Err(_)) | Err(_) => None,
        }
    }

    /// Fetches the package, gross weight and PDF link used by BOM export.
    /// Unlike the product-page JSON-LD, this endpoint exposes `encapStandard`,
    /// `weight`/`productWeight` and the direct `pdfUrl` in one response.
    pub async fn bom_product(&self, lcsc_id: &str) -> Result<LcscBomProduct> {
        let id = lcsc_id.trim();
        if id.is_empty() {
            return Err(AppError::Other(
                "missing LCSC ID for BOM export".to_string(),
            ));
        }
        let url = format!("{BOM_PRODUCT_DETAIL_API}?productCode={id}");
        let mut last_error = None;
        for attempt in 0..MAX_REQUEST_ATTEMPTS {
            let result: std::result::Result<Value, reqwest::Error> = async {
                let response = self.client.get(&url).send().await?.error_for_status()?;
                response.json::<Value>().await
            }
            .await;
            match result {
                Ok(value) => return bom_product_from_value(&value, id),
                Err(error) => last_error = Some(error),
            }
            if attempt + 1 < MAX_REQUEST_ATTEMPTS {
                tokio::time::sleep(Duration::from_millis(300 * (attempt as u64 + 1))).await;
            }
        }
        Err(AppError::Other(format!(
            "LCSC BOM product lookup failed for {id}: {}",
            error_chain(&last_error.expect("retry loop keeps the last error"))
        )))
    }

    /// Downloads the datasheet PDF to `path`. The caller owns the destination
    /// name, so the file is always `<料号>_A.pdf` in the datasheet folder.
    pub async fn download_datasheet(&self, url: &str, path: &std::path::Path) -> Result<()> {
        let mut last_error: Option<String> = None;
        let mut bytes = Vec::new();
        for attempt in 0..MAX_REQUEST_ATTEMPTS {
            let result: std::result::Result<Vec<u8>, reqwest::Error> = async {
                let response = self.client.get(url).send().await?.error_for_status()?;
                Ok(response.bytes().await?.to_vec())
            }
            .await;
            match result {
                Ok(downloaded) if !downloaded.is_empty() => {
                    bytes = downloaded;
                    break;
                }
                Ok(_) => last_error = Some("empty response".to_string()),
                Err(error) => last_error = Some(error_chain(&error)),
            }
            if attempt + 1 < MAX_REQUEST_ATTEMPTS {
                tokio::time::sleep(Duration::from_millis(400 * (attempt as u64 + 1))).await;
            }
        }
        if bytes.is_empty() {
            return Err(AppError::Other(format!(
                "datasheet download failed: {}",
                last_error.unwrap_or_else(|| "unknown error".to_string())
            )));
        }
        if bytes.is_empty() {
            return Err(AppError::InvalidResponse(
                "datasheet download was empty".to_string(),
            ));
        }
        if !bytes.starts_with(b"%PDF") {
            return Err(AppError::InvalidResponse(
                "datasheet response is not a PDF document".to_string(),
            ));
        }
        std::fs::write(path, &bytes)?;
        Ok(())
    }
}

fn error_chain(error: &(dyn std::error::Error + 'static)) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(error) = source {
        text.push_str(" -> ");
        text.push_str(&error.to_string());
        source = error.source();
    }
    text
}

impl Default for LcscClient {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) fn parse_product_json_ld(html: &str) -> Option<LcscProduct> {
    for script in json_ld_scripts(html) {
        let Ok(value) = serde_json::from_str::<Value>(&script) else {
            continue;
        };
        let Some(product) = product_from_json_ld(&value) else {
            continue;
        };
        return Some(product);
    }
    None
}

fn json_ld_scripts(html: &str) -> Vec<String> {
    let mut scripts = Vec::new();
    let mut rest = html;
    while let Some(script_index) = rest.find("<script") {
        rest = &rest[script_index..];
        let Some(tag_end) = rest.find('>') else {
            break;
        };
        let tag = &rest[..=tag_end];
        let is_json_ld =
            tag.contains("application/ld+json") || tag.contains("application\\/ld+json");
        rest = &rest[tag_end + 1..];
        let Some(close_index) = rest.find("</script>") else {
            break;
        };
        if is_json_ld {
            scripts.push(rest[..close_index].trim().to_string());
        }
        rest = &rest[close_index + "</script>".len()..];
    }
    scripts
}

fn product_from_json_ld(value: &Value) -> Option<LcscProduct> {
    let object = value.as_object()?;
    if !json_ld_type_matches(value, "Product") {
        return None;
    }

    let sku = object
        .get("sku")
        .and_then(Value::as_str)?
        .trim()
        .to_string();
    if sku.is_empty() {
        return None;
    }

    let manufacturer = object.get("brand").and_then(|brand| {
        brand
            .get("name")
            .and_then(Value::as_str)
            .or_else(|| brand.as_str())
    });

    let mut properties = Vec::new();
    if let Some(items) = object.get("additionalProperty").and_then(Value::as_array) {
        for item in items {
            let Some(name) = item.get("name").and_then(Value::as_str).map(str::trim) else {
                continue;
            };
            let Some(value) = item.get("value").and_then(Value::as_str).map(str::trim) else {
                continue;
            };
            if !name.is_empty() && !value.is_empty() && value != "-" {
                properties.push(LcscProperty {
                    name: name.to_string(),
                    value: value.to_string(),
                });
            }
        }
    }

    Some(LcscProduct {
        sku,
        mpn: non_empty_string(object.get("mpn").and_then(Value::as_str)),
        manufacturer: non_empty_string(manufacturer),
        description: non_empty_string(object.get("description").and_then(Value::as_str)),
        category: non_empty_string(object.get("category").and_then(Value::as_str)),
        datasheet_url: object
            .get("subjectOf")
            .and_then(|subject| subject.get("url"))
            .and_then(Value::as_str)
            .and_then(|url| non_empty_string(Some(url))),
        properties,
    })
}

fn json_ld_type_matches(value: &Value, expected: &str) -> bool {
    match value.get("@type") {
        Some(Value::String(kind)) => kind == expected,
        Some(Value::Array(kinds)) => kinds
            .iter()
            .any(|kind| kind.as_str().is_some_and(|kind| kind == expected)),
        _ => false,
    }
}

fn non_empty_string(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
}

fn bom_product_from_value(value: &Value, fallback_id: &str) -> Result<LcscBomProduct> {
    let code = value
        .get("code")
        .and_then(Value::as_i64)
        .unwrap_or_default();
    if code != 200 {
        return Err(AppError::InvalidResponse(format!(
            "LCSC BOM product lookup for {fallback_id} returned code {code}"
        )));
    }
    let result = value
        .get("result")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            AppError::InvalidResponse(format!(
                "LCSC BOM product lookup for {fallback_id} has no result"
            ))
        })?;
    let number = |key: &str| -> Option<f64> {
        let value = result.get(key)?;
        value
            .as_f64()
            .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
    };
    // `weight` is already in grams. `productWeight` is the same value in
    // kilograms; use it only when the gram field is absent or zero.
    let weight_grams = number("weight")
        .filter(|weight| *weight > 0.0)
        .or_else(|| number("productWeight").map(|kg| kg * 1000.0))
        .unwrap_or(0.0);
    let package = result
        .get("encapStandard")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    // `productModel` is the catalogue's product model ("RP2040"); `title` is
    // only a fallback for the rare record without a model field. BOM export
    // keeps it as catalogue metadata but takes Design Item ID from the workbook.
    let product_model = ["productModel", "title"]
        .into_iter()
        .find_map(|key| {
            result
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(ToOwned::to_owned)
        })
        .unwrap_or_else(|| fallback_id.to_string());
    let sku = result
        .get("productCode")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|sku| !sku.is_empty())
        .unwrap_or(fallback_id)
        .to_string();
    let datasheet_url = result
        .get("pdfUrl")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .map(ToOwned::to_owned);
    Ok(LcscBomProduct {
        sku,
        product_model,
        package,
        weight_grams,
        datasheet_url,
    })
}

#[cfg(test)]
mod tests {
    use super::{LcscProperty, bom_product_from_value, parse_product_json_ld};
    use serde_json::json;

    #[test]
    fn parses_product_json_ld_from_lcsc_page() {
        let html = r#"
<html><head>
<script type="application/ld+json">{"@context":"http://schema.org","@type":"Product","name":"DORABO DB2ERC-2.54-4P-GN","sku":"C2927505","mpn":"DB2ERC-2.54-4P-GN","brand":{"@type":"Brand","name":"DORABO"},"description":"4 Position Board Side/Socket - Closed 2.54mm Pitch Right-Angle Pin","category":"Connectors/Headers, Plugs and Sockets","additionalProperty":[{"@type":"PropertyValue","name":"Package","value":"Through Hole,Right Angle,P=2.54mm"},{"@type":"PropertyValue","name":"Color","value":"Green"},{"@type":"PropertyValue","name":"Termination Style","value":"-"}],"subjectOf":{"@type":"DigitalDocument","name":"Datasheet","url":"https://datasheet.lcsc.com/datasheet/pdf/file.pdf?productCode=C2927505"}}</script>
</head></html>"#;

        let product = parse_product_json_ld(html).expect("product metadata");
        assert_eq!(product.sku, "C2927505");
        assert_eq!(product.mpn.as_deref(), Some("DB2ERC-2.54-4P-GN"));
        assert_eq!(product.manufacturer.as_deref(), Some("DORABO"));
        assert_eq!(
            product.description.as_deref(),
            Some("4 Position Board Side/Socket - Closed 2.54mm Pitch Right-Angle Pin")
        );
        assert_eq!(
            product.properties,
            vec![
                LcscProperty {
                    name: "Package".to_string(),
                    value: "Through Hole,Right Angle,P=2.54mm".to_string()
                },
                LcscProperty {
                    name: "Color".to_string(),
                    value: "Green".to_string()
                }
            ]
        );
    }

    #[tokio::test]
    async fn optional_metadata_ignores_empty_id() {
        let product = super::LcscClient::new().product_detail_optional("").await;
        assert!(product.is_none());
    }

    #[test]
    fn parses_package_weight_and_pdf_for_bom_export() {
        let value = json!({
            "code": 200,
            "result": {
                "productCode": "C2040",
                "productModel": "RP2040",
                "title": "Raspberry Pi RP2040",
                "encapStandard": "LQFN-56(7x7)",
                "weight": 0.180,
                "productWeight": 0.00018,
                "pdfUrl": "https://datasheet.lcsc.com/example.pdf"
            }
        });
        let product = bom_product_from_value(&value, "C2040").unwrap();
        assert_eq!(product.sku, "C2040");
        assert_eq!(product.product_model, "RP2040");
        assert_eq!(product.package, "LQFN-56(7x7)");
        assert_eq!(product.weight_text(), "0.18");
        assert_eq!(
            product.datasheet_url.as_deref(),
            Some("https://datasheet.lcsc.com/example.pdf")
        );
    }

    #[test]
    fn bom_weight_falls_back_to_kilograms_when_grams_are_missing() {
        let value = json!({
            "code": 200,
            "result": {
                "productCode": "C1",
                "productModel": "RC0603FR-0710KL",
                "encapStandard": "0603",
                "weight": null,
                "productWeight": 0.000025,
                "pdfUrl": null
            }
        });
        let product = bom_product_from_value(&value, "C1").unwrap();
        assert_eq!(product.product_model, "RC0603FR-0710KL");
        assert_eq!(product.weight_text(), "0.025");
        assert_eq!(product.datasheet_url, None);
    }

    #[test]
    fn bom_model_prefers_product_model_over_the_catalogue_title() {
        let value = json!({
            "code": 200,
            "result": {
                "productCode": "C2040",
                "productModel": "RP2040",
                "title": "Raspberry Pi RP2040",
                "encapStandard": "LQFN-56(7x7)"
            }
        });
        let product = bom_product_from_value(&value, "C2040").unwrap();
        assert_eq!(product.product_model, "RP2040");

        let fallback = bom_product_from_value(
            &json!({"code": 200, "result": {"productCode": "C2040"}}),
            "C2040",
        )
        .unwrap();
        assert_eq!(fallback.product_model, "C2040");
    }
}
