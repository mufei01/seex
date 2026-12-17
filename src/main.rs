//! seex: the clipboard monitor and EDA library exporter.
//!
//! The window is drawn with GPUI; everything under `src/ui/` is the front end,
//! and the pipeline modules below do the EasyEDA/LCSC → KiCad/Altium work.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod altium;
mod batch;
mod bom;
mod bom_export;
mod cadence;
mod cli;
mod config;
mod custom_params;
mod easyeda;
mod error;
mod exporter;
mod extract;
mod ibom;
mod kicad;
mod lceda;
mod lcsc;
mod library_tools;
mod library_view;
mod metadata;
mod model_download;
mod model_placement;
mod monitor;
mod part_metadata;
mod progress;
mod step_logo;
mod step_model;
mod text_export;
mod ui;
mod update;
mod util;

fn main() {
    ui::run();
}

#[cfg(test)]
mod library_tests;
