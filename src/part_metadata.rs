//! Brief part information for the collected LCSC part numbers: name,
//! manufacturer, category, package and a few key parameters.
//!
//! The matched list should tell the user what a part actually is, not only its
//! C-number. The data comes from the LCEDA search API (the same source the BOM
//! export uses), fetched by one worker thread one part at a time with a pause
//! between requests so a long list does not get the host to throttle us.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

use crate::lceda::{LcedaClient, SearchItem};
use crate::ui::locale::Lang;
use crate::util::value_to_string;

/// One request per half second: the same pacing as the model queue.
pub const METADATA_INTERVAL: Duration = Duration::from_millis(500);

/// The short description shown under a matched LCSC part number.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PartSummary {
    /// Manufacturer part number, e.g. `RP2040`.
    pub name: String,
    pub manufacturer: String,
    /// Category path in both UI languages, e.g. `电阻 / 贴片电阻`.
    pub category_zh: String,
    pub category_en: String,
    /// Package / footprint, e.g. `LQFN-56(7x7)` or `0603`.
    pub package: String,
    /// A few key parameters, already joined for display.
    pub details_zh: String,
    pub details_en: String,
}

impl PartSummary {
    pub fn category(&self, lang: Lang) -> &str {
        match lang {
            Lang::Zh => &self.category_zh,
            Lang::En => &self.category_en,
        }
    }

    pub fn details(&self, lang: Lang) -> &str {
        match lang {
            Lang::Zh => &self.details_zh,
            Lang::En => &self.details_en,
        }
    }

    /// One line of brief facts: manufacturer, category, package and the key
    /// parameters. Empty fields are left out.
    pub fn facts_line(&self, lang: Lang) -> String {
        let mut facts: Vec<String> = Vec::new();
        let manufacturer = self.manufacturer.trim();
        if !manufacturer.is_empty() {
            facts.push(manufacturer.to_string());
        }
        let (category_label, package_label) = match lang {
            Lang::Zh => ("类目:", "封装:"),
            Lang::En => ("Category:", "Package:"),
        };
        let category = self.category(lang).trim();
        if !category.is_empty() {
            facts.push(format!("{category_label} {category}"));
        }
        let package = self.package.trim();
        if !package.is_empty() {
            facts.push(format!("{package_label} {package}"));
        }
        let details = self.details(lang).trim();
        if !details.is_empty() {
            facts.push(details.to_string());
        }
        facts.join(" · ")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PartMetadataStatus {
    #[default]
    Unknown,
    Loading,
    Ready(PartSummary),
    Failed(String),
}

/// Cache and fetch queue for the part summaries, shared with the worker.
#[derive(Default)]
pub struct PartMetadataState {
    pub entries: HashMap<String, PartMetadataStatus>,
    queue: VecDeque<String>,
    worker_running: bool,
    last_request_finished: Option<Instant>,
}

impl PartMetadataState {
    /// Keeps exactly the entries for the collected part numbers. Removed parts
    /// take their queued metadata request with them.
    pub fn sync(&mut self, ids: &[String]) {
        self.entries
            .retain(|id, _| ids.iter().any(|wanted| wanted == id));
        self.queue
            .retain(|id| ids.iter().any(|wanted| wanted == id));
        for id in ids {
            self.entries.entry(id.clone()).or_default();
        }
    }

    /// Queues every part whose summary has not been fetched yet. Returns
    /// whether the caller has to start the worker.
    pub fn enqueue_pending(&mut self, ids: &[String]) -> bool {
        let mut queued = false;
        for id in ids {
            let Some(status) = self.entries.get_mut(id) else {
                continue;
            };
            if *status == PartMetadataStatus::Unknown {
                *status = PartMetadataStatus::Loading;
                self.queue.push_back(id.clone());
                queued = true;
            }
        }
        if queued && !self.worker_running {
            self.worker_running = true;
            true
        } else {
            false
        }
    }

    fn pop_next(&mut self) -> Option<String> {
        while let Some(id) = self.queue.pop_front() {
            if matches!(self.entries.get(&id), Some(PartMetadataStatus::Loading)) {
                return Some(id);
            }
        }
        None
    }

    fn remaining_interval(&self) -> Duration {
        self.last_request_finished
            .map(|finished| METADATA_INTERVAL.saturating_sub(finished.elapsed()))
            .unwrap_or(Duration::ZERO)
    }

    pub fn finish(&mut self, id: &str, result: Result<PartSummary, String>) {
        if let Some(status) = self.entries.get_mut(id) {
            if *status == PartMetadataStatus::Loading {
                *status = match result {
                    Ok(summary) => PartMetadataStatus::Ready(summary),
                    Err(error) => PartMetadataStatus::Failed(summarize(&error)),
                };
            }
        }
    }
}

/// Looks up the brief information of one part from the LCEDA search API.
pub fn fetch_part_summary(lcsc_id: &str) -> Result<PartSummary, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?;
    let item = runtime
        .block_on(LcedaClient::new().select_item(lcsc_id, 1))
        .map_err(|error| error.to_string())?;
    Ok(summary_from_item(&item))
}

/// Runs the metadata queue on one worker thread: one request every half
/// second. Only one worker runs per state.
pub fn spawn_metadata_worker(state: Arc<Mutex<PartMetadataState>>) {
    std::thread::spawn(move || {
        loop {
            let (id, wait) = {
                let Ok(mut state) = state.lock() else {
                    return;
                };
                let Some(id) = state.pop_next() else {
                    state.worker_running = false;
                    return;
                };
                let wait = state.remaining_interval();
                (id, wait)
            };
            if !wait.is_zero() {
                std::thread::sleep(wait);
            }
            let still_wanted = state
                .lock()
                .map(|state| matches!(state.entries.get(&id), Some(PartMetadataStatus::Loading)))
                .unwrap_or(false);
            if !still_wanted {
                continue;
            }
            let result = fetch_part_summary(&id);
            if let Ok(mut state) = state.lock() {
                state.finish(&id, result);
                state.last_request_finished = Some(Instant::now());
            }
        }
    });
}

/// Turns one LCEDA search result into the brief display summary.
pub fn summary_from_item(item: &SearchItem) -> PartSummary {
    let attributes = item.raw.get("attributes").and_then(Value::as_object);
    let attr = |key: &str| attribute_text(attributes, key);

    let name = first_non_empty([
        attr("Manufacturer Part"),
        item.display_title.trim().to_string(),
        item.title.trim().to_string(),
        attr("LCSC Part Name"),
    ]);
    let manufacturer =
        first_non_empty([item.manufacturer.trim().to_string(), attr("Manufacturer")]);
    let package = first_non_empty([
        attr("Supplier Footprint"),
        attr("Package"),
        nested_text(item, &["footprint", "display_title"]),
    ]);
    let (category_zh, category_en) = category_names(item);
    let description = nested_text(item, &["description"]);
    let zh_from_description = description_parts(&description, 4);
    let details_zh = if zh_from_description.is_empty() {
        brief_parameters(attributes, 4)
    } else {
        zh_from_description
    };
    let details_en = brief_parameters(attributes, 4);

    PartSummary {
        name,
        manufacturer,
        category_zh,
        category_en,
        package,
        details_zh,
        details_en,
    }
}

fn attribute_text(attributes: Option<&Map<String, Value>>, key: &str) -> String {
    attributes
        .and_then(|attributes| attributes.get(key))
        .and_then(value_to_string)
        .map(|text| text.trim().to_string())
        .unwrap_or_default()
}

fn nested_text(item: &SearchItem, path: &[&str]) -> String {
    crate::util::nested_string(&item.raw, path)
        .map(|text| text.trim().to_string())
        .unwrap_or_default()
}

fn first_non_empty(values: impl IntoIterator<Item = String>) -> String {
    values
        .into_iter()
        .find(|value| !value.trim().is_empty())
        .unwrap_or_default()
}

/// The parent / child category names, localised. Falls back to the `Type`
/// attribute when the search result carries no tag names.
fn category_names(item: &SearchItem) -> (String, String) {
    let tags = item.raw.get("tags");
    let joined = |primary: &str, fallback: &str| -> String {
        let parent = tag_name(tags, "parent_tag", primary, fallback);
        let child = tag_name(tags, "child_tag", primary, fallback);
        join_non_empty(parent, child, " / ")
    };
    let zh = joined("name_cn", "name");
    let en = joined("name", "name_cn");
    if zh.is_empty() && en.is_empty() {
        let kind = attribute_text(
            item.raw.get("attributes").and_then(Value::as_object),
            "Type",
        );
        return (kind.clone(), kind);
    }
    let zh = if zh.is_empty() { en.clone() } else { zh };
    let en = if en.is_empty() { zh.clone() } else { en };
    (zh, en)
}

fn tag_name(tags: Option<&Value>, tag: &str, primary: &str, fallback: &str) -> String {
    let Some(tag) = tags.and_then(|tags| tags.get(tag)) else {
        return String::new();
    };
    let field = |name: &str| {
        tag.get(name)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(ToOwned::to_owned)
    };
    field(primary)
        .or_else(|| field(fallback))
        .unwrap_or_default()
}

fn join_non_empty(left: String, right: String, separator: &str) -> String {
    match (left.trim().is_empty(), right.trim().is_empty()) {
        (true, true) => String::new(),
        (true, false) => right.trim().to_string(),
        (false, true) => left.trim().to_string(),
        (false, false) => format!("{}{separator}{}", left.trim(), right.trim()),
    }
}

/// Takes the first few `key: value;` pieces of the Chinese description.
fn description_parts(description: &str, limit: usize) -> String {
    description
        .split([';', '；'])
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .take(limit)
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Picks the first few specification attributes, leaving out the bookkeeping
/// fields of the search result (supplier, model title, datasheet, ...).
fn brief_parameters(attributes: Option<&Map<String, Value>>, limit: usize) -> String {
    let Some(attributes) = attributes else {
        return String::new();
    };
    let mut values = Vec::new();
    for (key, value) in attributes {
        if is_bookkeeping_attribute(key) {
            continue;
        }
        let Some(text) = value_to_string(value) else {
            continue;
        };
        let text = text.trim();
        if text.is_empty() || text == "-" {
            continue;
        }
        values.push(text.to_string());
        if values.len() == limit {
            break;
        }
    }
    values.join(" · ")
}

fn is_bookkeeping_attribute(key: &str) -> bool {
    matches!(
        key,
        "LCSC Part Name"
            | "Supplier Part"
            | "Manufacturer"
            | "Manufacturer Part"
            | "Supplier Footprint"
            | "Supplier"
            | "JLCPCB Part Class"
            | "Add into BOM"
            | "Convert to PCB"
            | "Symbol"
            | "Footprint"
            | "Datasheet"
            | "Designator"
            | "Name"
            | "Type"
            | "Description"
            | "Package"
    ) || key.starts_with("3D Model")
}

fn summarize(message: &str) -> String {
    let line = message.lines().next().unwrap_or(message).trim();
    if line.chars().count() <= 120 {
        line.to_string()
    } else {
        format!("{}…", line.chars().take(120).collect::<String>())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn search_item(raw: Value) -> SearchItem {
        SearchItem {
            index: 1,
            display_title: raw
                .get("display_title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            title: raw
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            manufacturer: raw
                .get("attributes")
                .and_then(|attributes| attributes.get("Manufacturer"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            model_uuid: None,
            raw,
        }
    }

    fn resistor() -> SearchItem {
        search_item(json!({
            "product_code": "C25804",
            "display_title": "0603WAF1002T5E",
            "title": "0603waf1002t5e",
            "description": "电阻类型:厚膜电阻;阻值:10kΩ;精度:±1%;功率:100mW;工作电压:75V;",
            "tags": {
                "parent_tag": {"name": "Resistors", "name_cn": "电阻"},
                "child_tag": {"name": "Chip Resistor - Surface Mount", "name_cn": "贴片电阻"}
            },
            "attributes": {
                "Manufacturer": "UNI-ROYAL(厚声)",
                "Manufacturer Part": "0603WAF1002T5E",
                "Supplier Footprint": "0603",
                "LCSC Part Name": "厚膜电阻 10kΩ ±1% 100mW",
                "Power(Watts)": "100mW",
                "Tolerance": "±1%",
                "Value": "10kΩ",
                "Name": "={Value}"
            }
        }))
    }

    #[test]
    fn summary_has_name_category_package_and_brief_parameters() {
        let summary = summary_from_item(&resistor());
        assert_eq!(summary.name, "0603WAF1002T5E");
        assert_eq!(summary.manufacturer, "UNI-ROYAL(厚声)");
        assert_eq!(summary.package, "0603");
        assert_eq!(summary.category_zh, "电阻 / 贴片电阻");
        assert_eq!(
            summary.category_en,
            "Resistors / Chip Resistor - Surface Mount"
        );
        assert_eq!(
            summary.details_zh,
            "电阻类型:厚膜电阻 · 阻值:10kΩ · 精度:±1% · 功率:100mW"
        );
        assert_eq!(summary.details_en, "100mW · ±1% · 10kΩ");
        assert_eq!(summary.category(Lang::Zh), "电阻 / 贴片电阻");
        assert_eq!(summary.details(Lang::En), "100mW · ±1% · 10kΩ");
    }

    #[test]
    fn facts_line_labels_the_category_and_package_in_the_ui_language() {
        let summary = summary_from_item(&resistor());
        let zh = summary.facts_line(Lang::Zh);
        assert!(zh.contains("UNI-ROYAL(厚声)"));
        assert!(zh.contains("类目: 电阻 / 贴片电阻"));
        assert!(zh.contains("封装: 0603"));
        assert!(zh.contains("电阻类型:厚膜电阻"));
        let en = summary.facts_line(Lang::En);
        assert!(en.contains("Category: Resistors / Chip Resistor - Surface Mount"));
        assert!(en.contains("Package: 0603"));
        assert!(en.contains("100mW · ±1% · 10kΩ"));
    }

    #[test]
    fn a_result_without_tags_or_details_still_gives_a_name() {
        let item = search_item(json!({
            "display_title": "RP2040",
            "attributes": {
                "Manufacturer Part": "RP2040",
                "Manufacturer": "Raspberry Pi",
                "Supplier Footprint": "LQFN-56(7x7)",
                "Type": "单片机(MCU/MPU/SOC)",
                "Voltage - Supply": "1.8V~3.3V",
                "Core Size": "32 Bit"
            }
        }));
        let summary = summary_from_item(&item);
        assert_eq!(summary.name, "RP2040");
        assert_eq!(summary.category_zh, "单片机(MCU/MPU/SOC)");
        assert_eq!(summary.category_en, "单片机(MCU/MPU/SOC)");
        assert_eq!(summary.package, "LQFN-56(7x7)");
        assert_eq!(summary.details_zh, "1.8V~3.3V · 32 Bit");
        assert_eq!(summary.details_en, "1.8V~3.3V · 32 Bit");
        assert!(!summary.facts_line(Lang::Zh).is_empty());
    }

    #[test]
    fn metadata_queue_fetches_each_part_once_in_order() {
        let mut state = PartMetadataState::default();
        let listed = vec!["C2040".to_string(), "C25804".to_string()];
        state.sync(&listed);
        assert!(state.enqueue_pending(&listed));
        assert!(!state.enqueue_pending(&listed));
        assert_eq!(state.entries["C2040"], PartMetadataStatus::Loading);
        assert_eq!(state.entries["C25804"], PartMetadataStatus::Loading);
        let order: Vec<&str> = state.queue.iter().map(String::as_str).collect();
        assert_eq!(order, vec!["C2040", "C25804"]);

        let first = state.pop_next().expect("a queued part");
        assert_eq!(first, "C2040");
        let summary = summary_from_item(&resistor());
        state.finish("C2040", Ok(summary.clone()));
        assert_eq!(state.entries["C2040"], PartMetadataStatus::Ready(summary));

        let second = state.pop_next().expect("a queued part");
        assert_eq!(second, "C25804");
        state.finish("C25804", Err("timeout".to_string()));
        assert!(matches!(
            state.entries["C25804"],
            PartMetadataStatus::Failed(_)
        ));
        assert!(state.pop_next().is_none());

        // Removing a part from the collection drops its cached summary and
        // any request still queued for it.
        state.sync(&["C25804".to_string()]);
        assert!(!state.entries.contains_key("C2040"));
        assert!(state.entries.contains_key("C25804"));
    }

    #[test]
    fn metadata_requests_wait_half_a_second_after_the_last_one() {
        let mut state = PartMetadataState::default();
        assert_eq!(state.remaining_interval(), Duration::ZERO);
        state.last_request_finished = Some(Instant::now());
        let remaining = state.remaining_interval();
        assert!(remaining > Duration::ZERO);
        assert!(remaining <= METADATA_INTERVAL);
        state.last_request_finished =
            Some(Instant::now() - METADATA_INTERVAL - Duration::from_millis(1));
        assert_eq!(state.remaining_interval(), Duration::ZERO);
    }
}
