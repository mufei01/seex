//! User-set schematic library parameters, applied on top of the parameters a
//! fetch brings back from EasyEDA / LCSC before an export runs.
//!
//! The Export page carries a switch and an editor for these rows: a designator
//! that replaces the fetched one, and parameter rows (name + value). While the
//! switch is on and the editor holds rows, the fetched parameter list is not
//! imported at all — the export writes the custom rows only. With nothing set,
//! the export behaves exactly as before and uses the fetched values.

use serde::{Deserialize, Serialize};

/// One row of the editor: a parameter name and its value.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomParameter {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub value: String,
}

/// Everything the editor holds. `enabled` is the Export page switch; the two
/// fields below are what the switch turns on and off.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomSchParams {
    /// Whether an export uses these rows at all.
    pub enabled: bool,
    /// The reference designator written instead of the fetched one (e.g. `R?`).
    #[serde(default)]
    pub designator: String,
    /// The parameter rows, in the order the editor shows them.
    #[serde(default)]
    pub parameters: Vec<CustomParameter>,
}

impl CustomSchParams {
    /// Whether the switch is on and at least one designator or named row is set.
    /// An editor left empty behaves exactly like the switch being off.
    pub fn is_active(&self) -> bool {
        if !self.enabled {
            return false;
        }
        !self.designator.trim().is_empty()
            || self
                .parameters
                .iter()
                .any(|parameter| !parameter.name.trim().is_empty())
    }

    /// The designator to write instead of the fetched one, when one is set.
    pub fn designator_override(&self) -> Option<String> {
        if !self.is_active() {
            return None;
        }
        let designator = self.designator.trim();
        (!designator.is_empty()).then(|| designator.to_string())
    }

    /// The rows worth applying: trimmed, with a non-empty name. Two rows with the
    /// same name collapse to the last one, case-insensitively. A row that names a
    /// parameter but leaves its value empty carries the wildcard placeholder `*`
    /// instead of an empty value.
    pub fn rows(&self) -> Vec<(String, String)> {
        if !self.is_active() {
            return Vec::new();
        }
        let mut rows: Vec<(String, String)> = Vec::new();
        for parameter in &self.parameters {
            let name = parameter.name.trim();
            if name.is_empty() {
                continue;
            }
            let trimmed = parameter.value.trim();
            let value = if trimmed.is_empty() {
                "*".to_string()
            } else {
                trimmed.to_string()
            };
            match rows
                .iter()
                .position(|(existing, _)| existing.eq_ignore_ascii_case(name))
            {
                Some(index) => rows[index].1 = value,
                None => rows.push((name.to_string(), value)),
            }
        }
        rows
    }

    /// Overlay the rows on a fetched parameter list. When the editor holds rows
    /// and the switch is on, the fetched list is **not** imported at all: the
    /// export writes the custom rows only. With no rows, the fetched list is
    /// kept untouched (a designator alone still overrides the designator).
    pub fn overlay(&self, fetched: Vec<(String, String)>) -> Vec<(String, String)> {
        let rows = self.rows();
        if rows.is_empty() {
            return fetched;
        }
        rows
    }

    /// The designator to write: the custom one when set, otherwise the fetched one.
    pub fn resolve_designator(&self, fetched: Option<String>) -> Option<String> {
        self.designator_override().or(fetched)
    }
}

/// Apply custom parameters to a designator and a parameter list: the shared
/// shape of the three export pipelines.
pub fn apply_custom(
    custom: &CustomSchParams,
    designator: Option<String>,
    parameters: Vec<(String, String)>,
) -> (Option<String>, Vec<(String, String)>) {
    if !custom.is_active() {
        return (designator, parameters);
    }
    (
        custom.resolve_designator(designator),
        custom.overlay(parameters),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(enabled: bool, designator: &str, rows: Vec<(&str, &str)>) -> CustomSchParams {
        CustomSchParams {
            enabled,
            designator: designator.to_string(),
            parameters: rows
                .into_iter()
                .map(|(name, value)| CustomParameter {
                    name: name.to_string(),
                    value: value.to_string(),
                })
                .collect(),
        }
    }

    #[test]
    fn an_empty_editor_behaves_like_the_switch_being_off() {
        let empty = params(true, "", vec![("", ""), ("  ", "x")]);
        assert!(!empty.is_active());
        assert_eq!(empty.rows().len(), 0);
        let fetched = vec![("Voltage".to_string(), "3.3V".to_string())];
        assert_eq!(empty.overlay(fetched.clone()), fetched);
        assert_eq!(empty.designator_override(), None);
    }

    #[test]
    fn a_switch_off_editor_is_never_applied() {
        let off = params(false, "R?", vec![("Vendor", "ACME")]);
        assert!(!off.is_active());
        assert_eq!(off.rows().len(), 0);
        let fetched = vec![("Vendor".to_string(), "other".to_string())];
        assert_eq!(off.overlay(fetched.clone()), fetched);
    }

    #[test]
    fn custom_rows_replace_the_fetched_list_entirely() {
        let custom = params(true, "", vec![("voltage", "5V"), ("Owner", "me")]);
        let fetched = vec![
            ("Manufacturer".to_string(), "X".to_string()),
            ("Voltage".to_string(), "3.3V".to_string()),
            ("Package".to_string(), "0402".to_string()),
        ];
        let overlaid = custom.overlay(fetched);
        // The fetched parameters are not imported: only the custom rows remain.
        assert_eq!(
            overlaid,
            vec![
                ("voltage".to_string(), "5V".to_string()),
                ("Owner".to_string(), "me".to_string()),
            ]
        );
    }

    #[test]
    fn a_designator_alone_keeps_the_fetched_parameters() {
        let custom = params(true, "R?", vec![]);
        let fetched = vec![("Voltage".to_string(), "3.3V".to_string())];
        assert_eq!(custom.overlay(fetched.clone()), fetched);
        assert_eq!(custom.designator_override().as_deref(), Some("R?"));
    }

    #[test]
    fn the_designator_override_wins_only_when_set() {
        let custom = params(true, " R? ", vec![("", "")]);
        assert_eq!(custom.designator_override().as_deref(), Some("R?"));
        assert_eq!(
            custom.resolve_designator(Some("U?".to_string())).as_deref(),
            Some("R?")
        );
        let no_designator = params(true, "", vec![("", "")]);
        assert_eq!(
            no_designator
                .resolve_designator(Some("U?".to_string()))
                .as_deref(),
            Some("U?")
        );
    }

    #[test]
    fn rows_are_trimmed_and_duplicates_collapse_to_the_last() {
        let custom = params(true, "", vec![(" Name ", " 4.7k "), ("name", "10k")]);
        assert_eq!(custom.rows(), vec![("Name".to_string(), "10k".to_string())]);
    }

    #[test]
    fn a_named_row_with_an_empty_value_carries_the_wildcard() {
        let custom = params(true, "", vec![("Vendor", "  "), ("Value", "")]);
        assert_eq!(
            custom.rows(),
            vec![
                ("Vendor".to_string(), "*".to_string()),
                ("Value".to_string(), "*".to_string()),
            ]
        );
    }

    #[test]
    fn saved_settings_round_trip() {
        let custom = CustomSchParams {
            enabled: true,
            designator: "U?".to_string(),
            parameters: vec![CustomParameter {
                name: "A".to_string(),
                value: "1".to_string(),
            }],
        };
        let json = serde_json::to_string(&custom).unwrap();
        let restored: CustomSchParams = serde_json::from_str(&json).unwrap();
        assert_eq!(restored, custom);
        // An old settings file without the new fields still loads.
        let legacy: CustomSchParams = serde_json::from_str(r#"{"enabled":true}"#).unwrap();
        assert!(legacy.enabled);
        assert!(legacy.parameters.is_empty());
        assert_eq!(legacy.designator, "");
    }
}
