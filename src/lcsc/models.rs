#[derive(Debug, Clone, Default)]
pub struct LcscProduct {
    pub sku: String,
    pub mpn: Option<String>,
    pub manufacturer: Option<String>,
    pub description: Option<String>,
    pub category: Option<String>,
    pub datasheet_url: Option<String>,
    pub properties: Vec<LcscProperty>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LcscProperty {
    pub name: String,
    pub value: String,
}

/// The catalogue fields the BOM export needs. They come from LiChuang's
/// product-detail endpoint, where the package name and gross weight are plain
/// values instead of text scraped from the product page.
#[derive(Debug, Clone, PartialEq)]
pub struct LcscBomProduct {
    pub sku: String,
    /// LiChuang's product model (`productModel`, for example `RP2040`). BOM
    /// exports use it as Altium's Design Item ID and library reference instead
    /// of the user's PLM part number.
    pub product_model: String,
    /// The catalogue's "商品封装" (for example `LQFN-56(7x7)`).
    pub package: String,
    /// Gross weight in grams ("商品毛重").
    pub weight_grams: f64,
    /// Direct URL of the PDF datasheet, when the catalogue has one.
    pub datasheet_url: Option<String>,
}

impl LcscBomProduct {
    /// The catalogue's product model, or `fallback` when the record has no
    /// usable model. This is the value Altium should show as Design Item ID.
    pub fn design_item_id<'a>(&'a self, fallback: &'a str) -> &'a str {
        let model = self.product_model.trim();
        if model.is_empty() { fallback } else { model }
    }

    /// The value written to the `重量` schematic parameter: a bare number only
    /// (the catalogue stores grams, so `0.18` means 0.18 g; no unit suffix).
    pub fn weight_text(&self) -> String {
        if !self.weight_grams.is_finite() || self.weight_grams <= 0.0 {
            return String::new();
        }
        let text = format!("{:.6}", self.weight_grams);
        let trimmed = text.trim_end_matches('0').trim_end_matches('.');
        trimmed.to_string()
    }
}
