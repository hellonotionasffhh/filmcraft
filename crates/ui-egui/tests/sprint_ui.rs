//! Native packaged-release smoke harness using the same production UI fixtures as the full suite.
//! Build just the touched modules here to avoid linking the entire integration suite twice.
#![allow(dead_code)]

#[path = "it/support.rs"]
mod support;
#[path = "it/graphics_handles_ui.rs"]
mod graphics_handles_ui;
#[path = "it/workspaces_ui.rs"]
mod workspaces_ui;
#[path = "it/status_bar_ui.rs"]
mod status_bar_ui;
#[path = "it/transcript_ui.rs"]
mod transcript_ui;
#[path = "it/monitor_geometry.rs"]
mod monitor_geometry;
#[path = "it/chrome_ui.rs"]
mod chrome_ui;
#[path = "it/perf_ui.rs"]
mod perf_ui;
#[path = "it/timeline_trim_ui.rs"]
mod timeline_trim_ui;
#[path = "it/caption_properties_ui.rs"]
mod caption_properties_ui;
#[path = "it/transform_handles_ui.rs"]
mod transform_handles_ui;
#[path = "it/edit_point_menu_ui.rs"]
mod edit_point_menu_ui;
#[path = "it/smart_edit_ui.rs"]
mod smart_edit_ui;
#[path = "it/scrub_stream_ui.rs"]
mod scrub_stream_ui;
#[path = "it/timeline_scroll_ui.rs"]
mod timeline_scroll_ui;
#[path = "it/export_ui.rs"]
mod export_ui;
#[path = "it/essential_sound_ui.rs"]
mod essential_sound_ui;
#[path = "it/export_menu_ui.rs"]
mod export_menu_ui;
