//! One module per page of the window. Each is an `impl SeexUi` block so the
//! pages can live in their own files while sharing the single view entity that
//! GPUI renders.

pub mod ad_convert;
pub mod bom_export;
pub mod export;
pub mod font;
pub mod libraries;
pub mod models;
pub mod monitor;
pub mod more;
pub mod settings;
pub mod wave_bom;
