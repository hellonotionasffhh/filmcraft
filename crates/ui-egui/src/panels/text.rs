//! The Text panel: Transcript / Captions / Graphics tabs. The Graphics tab lists the text of every
//! text layer in the sequence's graphics (#1487), with a search; clicking an entry goes to its clip
//! and selects the layer, and the text edits in place (`graphics.set`). The Captions tab lists the caption
//! segments of a caption track with editable in/out timecodes and text, a toolbar (add, split,
//! merge, delete), track choice and the track style. Every edit dispatches a `captions.*` engine
//! command; every widget registers an automation id (`text.*`). The Transcript tab shows the
//! sequence transcript as speaker paragraphs of clickable words (click, Shift+click to extend);
//! the selection marks In/Out and can be extracted or lifted (`transcript.*` commands).

use egui::{Align2, Color32, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use filmcraft_project::{CaptionAlign, CaptionAnchor, CaptionFormat, CaptionStyle};
use filmcraft_time::{TimeDisplay, format_time};
use serde_json::{Value, json};

use crate::FilmcraftApp;
use crate::icons::{self, Icon};
use crate::theme::Tokens;

const TABS: [&str; 4] = ["Transcript", "Captions", "Graphics", "Smart Edit"];

/// The width a tab label needs: 7 px per character, which the strip was laid out with for Latin
/// text, or the label as drawn if that is wider (Japanese glyphs are about twice as wide, and a
/// per-character estimate alone let a label run into the next tab). Measured in the semibold the
/// active tab uses, so selecting a tab does not move its neighbours.
fn tab_text_width(painter: &egui::Painter, label: &str) -> f32 {
    let drawn = painter.layout_no_wrap(label.to_string(), Tokens::semibold(12.5), Color32::WHITE).size().x;
    (label.chars().count() as f32 * 7.0).max(drawn)
}

pub fn show(app: &mut FilmcraftApp, ui: &mut egui::Ui, rect: Rect) {
    let t = app.tokens;
    ui.painter().rect_filled(rect, 0.0, t.panel_bg);
    // tabs
    let mut x = rect.min.x + 12.0;
    for tab in TABS {
        let shown = crate::i18n::t(tab);
        let text_w = tab_text_width(ui.painter(), shown);
        let w = text_w + 16.0;
        let r = Rect::from_min_size(pos2(x, rect.min.y + 4.0), vec2(w, 24.0));
        let resp = ui.interact(r, egui::Id::unique(("text-tab", tab)), Sense::click());
        let active = app.ui.text_tab == tab || (tab == "Captions" && app.ui.text_tab == "Caption settings");
        ui.painter().text(
            pos2(r.min.x, r.center().y),
            Align2::LEFT_CENTER,
            shown,
            if active { Tokens::semibold(12.5) } else { Tokens::ui(12.5) },
            if active { t.text } else { t.text_dim },
        );
        if active {
            ui.painter().line_segment([pos2(r.min.x, r.max.y), pos2(r.min.x + text_w, r.max.y)], Stroke::new(2.0, t.text));
        }
        app.auto.add(&format!("text.tab.{tab}"), r, tab);
        if resp.clicked() {
            app.ui.text_tab = tab.to_string();
        }
        x += w + 6.0;
    }
    let body = Rect::from_min_max(pos2(rect.min.x, rect.min.y + 34.0), rect.max);
    match app.ui.text_tab.as_str() {
        "Captions" => captions(app, ui, body),
        "Caption settings" => caption_settings(app, ui, body),
        "Transcript" => transcript(app, ui, body),
        "Smart Edit" => smart_edit(app, ui, body),
        _ => graphics(app, ui, body),
    }
}

fn tool_button(app: &mut FilmcraftApp, ui: &mut egui::Ui, r: Rect, icon: Icon, id: &str, label: &str, enabled: bool) -> bool {
    let t = app.tokens;
    let resp = ui.interact(r, egui::Id::unique(("text-tool", id)), if enabled { Sense::click() } else { Sense::hover() });
    if enabled && resp.hovered() {
        ui.painter().rect_filled(r, 3.0, t.hover);
    }
    icons::paint(ui.painter(), r.shrink(5.0), icon, if enabled { t.icon } else { t.text_faint });
    app.auto.add(id, r, label);
    resp.on_hover_text(label).clicked() && enabled
}

/// Focus the editable cue at the playhead, regardless of any stale row selection.
pub(crate) fn edit_caption_at_playhead(app: &mut FilmcraftApp, ctx: &egui::Context) -> Result<Value, String> {
    let track_key = egui::Id::unique("text-cap-track");
    let t = app.session.playhead();
    let seq = app.session.active_sequence().ok_or_else(|| "Open a sequence to edit captions".to_owned())?;
    let preferred = ctx.data(|d| d.get_temp::<usize>(track_key)).or_else(|| {
        app.session.state.caption_selection.first().and_then(|id| seq.caption_tracks.iter().position(|tr| tr.caption(*id).is_some()))
    });
    let editable = |i: usize, tr: &filmcraft_project::CaptionTrack| {
        if !tr.enabled || tr.locked {
            return None;
        }
        tr.caption_at(t).map(|cue| (i, cue.id))
    };
    let at = preferred.and_then(|i| seq.caption_tracks.get(i).and_then(|tr| editable(i, tr)))
        .or_else(|| seq.caption_tracks.iter().enumerate().find_map(|(i, tr)| editable(i, tr)));
    let (track, cue) = at.ok_or_else(|| "No editable caption at the playhead".to_owned())?;
    if app.session.mixrec.active() || app.session.mcrec.active() || app.session.voiceover.recording() {
        return Err("Stop recording before editing the caption at the playhead".into());
    }
    if app.playback.playing || app.playback.preroll.is_some() {
        app.stop();
    }
    app.session.execute("captions.select", json!({"captions":[cue.0]})).map_err(|e| e.to_string())?;
    app.show_panel(crate::dock::PanelKind::Text);
    app.ui.text_tab = "Captions".into();
    app.ui.caption_search.clear();
    ctx.data_mut(|d| {
        d.insert_temp(track_key, track);
        d.insert_temp(egui::Id::unique("caption-edit-at-playhead"), cue.0);
    });
    ctx.request_repaint();
    Ok(json!({"caption":cue.0}))
}

fn captions(app: &mut FilmcraftApp, ui: &mut egui::Ui, rect: Rect) {
    let t = app.tokens;
    let project = app.session.project.clone();
    let Some(seq) = app.session.state.active_sequence.and_then(|id| project.sequence(id)) else {
        crate::dock::placeholder(ui, rect, &t, tl!("Open a sequence to work with captions"));
        return;
    };
    let mut header = ui.new_child(egui::UiBuilder::new()
        .max_rect(Rect::from_min_size(rect.min + vec2(8.0, 0.0), vec2(rect.width() - 16.0, 24.0)))
        .id_salt("captions-view-setup"));
    let setup = header.small_button("Caption settings");
    app.auto.add("text.captions.captionSettings", setup.rect, "Caption settings");
    if setup.clicked() { app.ui.text_tab = "Caption settings".into(); }
    let rect = Rect::from_min_max(rect.min + vec2(0.0, 24.0), rect.max);
    let mut actions: Vec<(String, Value)> = Vec::new();
    if seq.caption_tracks.is_empty() {
        let c = rect.center();
        icons::paint(ui.painter(), Rect::from_center_size(c - vec2(0.0, 70.0), vec2(40.0, 40.0)), Icon::Captions, t.text_dim);
        ui.painter().text(c - vec2(0.0, 30.0), Align2::CENTER_CENTER, tl!("Add captions"), Tokens::semibold(16.0), t.text);
        ui.painter().text(c - vec2(0.0, 8.0), Align2::CENTER_CENTER, tl!("Create a caption track or import a caption file."), Tokens::ui(12.0), t.text_dim);
        for (i, (id, label, cmd)) in [
            ("text.captions.newTrack", tl!("Create new caption track"), "captions.newTrack"),
            ("text.captions.import", tl!("Import captions file…"), "captions.import"),
        ]
        .into_iter()
        .enumerate()
        {
            let r = Rect::from_center_size(c + vec2(0.0, 26.0 + i as f32 * 34.0), vec2(200.0, 26.0));
            let resp = ui.interact(r, egui::Id::unique(id), Sense::click());
            ui.painter().rect_filled(r, 13.0, if i == 0 { if resp.hovered() { t.accent_hover } else { t.accent } } else { t.field_bg });
            ui.painter().text(r.center(), Align2::CENTER_CENTER, label, Tokens::semibold(12.0), if i == 0 { Color32::WHITE } else { t.text });
            app.auto.add(id, r, label);
            if resp.clicked() {
                actions.push((cmd.into(), json!({})));
            }
        }
        run(app, ui, actions);
        return;
    }
    let rate = seq.settings.frame_rate;
    let df = seq.settings.drop_frame;
    let tc = |x: filmcraft_time::Tick| format_time(x, rate, df, TimeDisplay::Timecode, 48_000);
    // the track shown: the one holding the first selected caption, else C1
    let sel = app.session.state.caption_selection.clone();
    let track_idx = sel.first().and_then(|c| seq.caption_tracks.iter().position(|tr| tr.caption(*c).is_some())).unwrap_or(0);
    let track_idx = ui.ctx().data(|d| d.get_temp::<usize>(egui::Id::unique("text-cap-track"))).filter(|i| *i < seq.caption_tracks.len()).unwrap_or(track_idx);
    let track = &seq.caption_tracks[track_idx];

    // ---- toolbar: search, track picker, add / split / merge / delete
    let bar = Rect::from_min_size(rect.min + vec2(10.0, 2.0), vec2(rect.width() - 20.0, 26.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(bar.min, vec2(170.0f32.min(bar.width() * 0.4), 24.0))));
    let sresp = crate::widgets::search_field(&mut child, &mut app.ui.caption_search, tl!("Search"), 170.0f32.min(bar.width() * 0.4), &t);
    app.auto.add("text.captions.search", sresp.rect, "Search captions");
    let mut x = bar.min.x + 180.0f32.min(bar.width() * 0.4 + 10.0);
    let picker = Rect::from_min_size(pos2(x, bar.min.y + 1.0), vec2(130.0, 22.0));
    let label = format!("C{} · {}", track_idx + 1, track.name);
    let presp = crate::widgets::dropdown_text(ui, picker, &label, &t, egui::Id::unique("text-cap-track-picker"));
    app.auto.add("text.captions.track", picker, "Caption track");
    egui::Popup::menu(&presp).show(|ui| {
        for (i, tr) in seq.caption_tracks.iter().enumerate() {
            if ui.selectable_label(i == track_idx, format!("C{} · {} ({})", i + 1, tr.name, crate::i18n::t(tr.format.label()))).clicked() {
                ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("text-cap-track"), i));
            }
        }
        ui.separator();
        for f in CaptionFormat::ALL {
            if ui.button(tlf!("New {format} track", format = crate::i18n::t(f.label()))).clicked() {
                actions.push(("captions.newTrack".into(), json!({"format": f.label()})));
            }
        }
    });
    x = picker.max.x + 8.0;
    let ph = app.session.playhead();
    let any_sel = !sel.is_empty();
    let under = track.caption_at(ph).filter(|c| c.start < ph).map(|c| c.id);
    let tools: [(Icon, &str, &str, bool, &str, Value); 5] = [
        (Icon::Plus, "text.captions.add", tl!("Add caption at playhead"), track.caption_at(ph).is_none(), "captions.add", json!({"track": track.id.0})),
        (
            Icon::Razor,
            "text.captions.split",
            tl!("Split caption at playhead"),
            under.is_some(),
            "captions.split",
            json!({"caption": under.map(|c| c.0), "time": ph.0}),
        ),
        (Icon::Link, "text.captions.merge", tl!("Merge selected captions"), sel.len() > 1, "captions.merge", json!({})),
        (Icon::Trash, "text.captions.delete", tl!("Delete selected captions"), any_sel, "captions.delete", json!({})),
        (Icon::Export, "text.captions.export", "Export captions…", !track.captions.is_empty(), "captions.export", json!({"track": track.id.0})),
    ];
    for (icon, id, label, enabled, cmd, params) in tools {
        let r = Rect::from_min_size(pos2(x, bar.min.y), vec2(24.0, 24.0));
        if r.max.x > rect.max.x {
            break;
        }
        if tool_button(app, ui, r, icon, id, label, enabled) {
            actions.push((cmd.into(), params));
        }
        x += 28.0;
    }

    // ---- style strip: its controls wrap onto more rows in a narrow panel, so the strip is as tall
    // as they were on the last frame (one 30 px row at least, half the panel at most)
    let strip_id = egui::Id::unique(("caption-style-height", track.id.0));
    let max_h = (rect.height() * 0.5).max(30.0);
    let style_h = ui.ctx().data(|d| d.get_temp::<f32>(strip_id)).unwrap_or(30.0).clamp(30.0, max_h);
    let style_rect = Rect::from_min_max(pos2(rect.min.x + 10.0, rect.max.y - style_h), pos2(rect.max.x - 10.0, rect.max.y - 2.0));
    // when the wrapped controls are taller than the cap, the strip scrolls so every row stays reachable
    let mut strip_ui = ui.new_child(egui::UiBuilder::new().max_rect(style_rect).id_salt("caption-style-strip"));
    let scroll = egui::ScrollArea::vertical().id_salt(("caption-style-scroll", track.id.0)).auto_shrink([false, false]).show(&mut strip_ui, |ui| {
        let r = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), style_h));
        let used = style_strip(app, ui, r, track_idx, &mut actions);
        // the strip's child doesn't advance this ui's cursor: claim its height so the scroll area knows it
        ui.allocate_rect(Rect::from_min_size(r.min, vec2(r.width(), used.max(1.0))), Sense::hover());
        used
    });
    let used = scroll.inner;
    // capped like style_h, so controls taller than the cap don't request a repaint every frame
    let wanted = (used + 6.0).clamp(30.0, max_h);
    if (wanted - style_h).abs() > 0.5 {
        ui.ctx().data_mut(|d| d.insert_temp(strip_id, wanted));
        ui.ctx().request_repaint();
    }

    // ---- segment list
    let list = Rect::from_min_max(pos2(rect.min.x + 6.0, bar.max.y + 8.0), pos2(rect.max.x - 6.0, style_rect.min.y - 6.0));
    ui.painter().rect_filled(list, 3.0, t.app_bg);
    let q = app.ui.caption_search.to_lowercase();
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(list.shrink(4.0)).id_salt("caption-list"));
    let current = track.caption_at(ph).map(|c| c.id);
    let edit_request = ui.data_mut(|d| {
        let key = egui::Id::unique("caption-edit-at-playhead");
        let cue = d.get_temp::<u64>(key);
        d.remove::<u64>(key);
        cue
    });
    if current.is_none() {
        ui.data_mut(|d| d.remove::<u64>(egui::Id::unique("caption-follow")));
    }
    egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt("caption-scroll").show(&mut child, |ui| {
        ui.set_width(list.width() - 12.0);
        let mut shown = 0;
        for (n, c) in track.captions.iter().enumerate() {
            if !q.is_empty() && !c.text.to_lowercase().contains(&q) && !c.speaker.as_deref().unwrap_or("").to_lowercase().contains(&q) {
                continue;
            }
            shown += 1;
            let selected = sel.contains(&c.id);
            let fill = if selected {
                t.row_selected
            } else if n % 2 == 1 {
                t.row_alt
            } else {
                Color32::TRANSPARENT
            };
            let frame = egui::Frame::NONE.fill(fill).inner_margin(egui::Margin::symmetric(6, 4)).corner_radius(3.0);
            let fr = frame.show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(92.0);
                        let num = ui.add(egui::Button::new(egui::RichText::new(format!("{}", n + 1)).size(11.0).color(t.text_dim)).frame(false));
                        app.auto.add(&format!("text.captions.{}.goto", c.id.0), num.rect, "Go to caption");
                        if num.clicked() {
                            if ui.input(|i| i.modifiers.command || i.modifiers.shift) {
                                actions.push(("captions.select".into(), json!({"captions": [c.id.0], "add": true})));
                            } else {
                                actions.push(("captions.goTo".into(), json!({"caption": c.id.0})));
                            }
                        }
                        for (edge, val) in [("in", c.start), ("out", c.end())] {
                            let key = egui::Id::unique(("cap-tc", c.id.0, edge));
                            let mut buf = ui.data(|d| d.get_temp::<String>(key)).unwrap_or_else(|| tc(val));
                            let resp = crate::widgets::accessible_name(
                                ui.add(
                                    egui::TextEdit::singleline(&mut buf)
                                        .id(key.with("te"))
                                        .desired_width(88.0)
                                        .font(Tokens::mono(11.0))
                                        .text_color(if edge == "in" { t.hot_text } else { t.text_dim }),
                                ),
                                if edge == "in" { "Caption in" } else { "Caption out" },
                            );
                            app.auto.add(&format!("text.captions.{}.{edge}", c.id.0), resp.rect, if edge == "in" { "Caption in" } else { "Caption out" });
                            if resp.has_focus() {
                                ui.data_mut(|d| d.insert_temp(key, buf.clone()));
                            } else {
                                ui.data_mut(|d| d.remove::<String>(key));
                            }
                            if resp.lost_focus() && buf.trim() != tc(val) {
                                let k = if edge == "in" { "startTimecode" } else { "endTimecode" };
                                actions.push(("captions.setTimes".into(), json!({"caption": c.id.0, k: buf.trim()})));
                            }
                        }
                    });
                    ui.vertical(|ui| {
                        if let Some(sp) = &c.speaker {
                            ui.label(egui::RichText::new(sp).size(11.0).color(t.text_dim).strong());
                        }
                        let key = egui::Id::unique(("cap-text", c.id.0));
                        if edit_request == Some(c.id.0) {
                            ui.memory_mut(|m| m.request_focus(key.with("te")));
                        }
                        let mut buf = ui.data(|d| d.get_temp::<String>(key)).unwrap_or_else(|| c.text.clone());
                        let resp = if crate::rtl::has_rtl(&buf) && !ui.memory(|m| m.has_focus(key.with("te"))) {
                            reading_order(ui, &buf, key.with("te"))
                        } else {
                            crate::widgets::accessible_name(
                                ui.add(
                                    egui::TextEdit::multiline(&mut buf)
                                        .id(key.with("te"))
                                        .desired_rows(1)
                                        .desired_width(ui.available_width())
                                        .font(Tokens::ui(12.5))
                                        .frame(egui::Frame::NONE),
                                ),
                                "Caption text",
                            )
                        };
                        app.auto.add(&format!("text.captions.{}.text", c.id.0), resp.rect, "Caption text");
                        if resp.has_focus() {
                            ui.data_mut(|d| d.insert_temp(key, buf.clone()));
                            if !selected {
                                actions.push(("captions.select".into(), json!({"captions": [c.id.0]})));
                            }
                        } else {
                            ui.data_mut(|d| d.remove::<String>(key));
                        }
                        if resp.lost_focus() && buf != c.text {
                            actions.push(("captions.setText".into(), json!({"caption": c.id.0, "text": buf})));
                        }
                    });
                });
            });
            let row = fr.response.rect;
            if edit_request == Some(c.id.0) {
                ui.scroll_to_rect(row, Some(egui::Align::Center));
            }
            if current == Some(c.id) {
                ui.painter().rect_stroke(row, 3.0, Stroke::new(1.0, t.accent), StrokeKind::Inside);
                // the list follows the playhead: each caption it reaches is brought to the middle
                // once, but never while a field is being edited
                let follow = egui::Id::unique("caption-follow");
                if ui.data(|d| d.get_temp::<u64>(follow)) != Some(c.id.0) && !crate::framework::field_focused(ui.ctx(), None) {
                    ui.scroll_to_rect(row, Some(egui::Align::Center));
                    ui.data_mut(|d| d.insert_temp(follow, c.id.0));
                }
            }
            app.auto.add(&format!("text.captions.{}.row", c.id.0), row, &c.text);
            ui.add_space(2.0);
        }
        if shown == 0 {
            ui.label(
                egui::RichText::new(if q.is_empty() {
                    tl!("No captions on this track. Press + to add one at the playhead.")
                } else {
                    tl!("No matching captions.")
                })
                .color(t.text_faint),
            );
        }
    });
    run(app, ui, actions);
}

/// A text layer of a graphic clip in the active sequence, for the Graphics tab.
#[derive(Clone, Debug, PartialEq)]
pub struct GraphicText {
    pub clip: filmcraft_project::ClipId,
    /// The layer's number among the clip's layers (what `graphics.set` / `graphics.selectLayer` take).
    pub layer: usize,
    pub start: filmcraft_time::Tick,
    /// The track's label (`V2`).
    pub track: String,
    /// The layer's own name, when it has one.
    pub name: Option<String>,
    pub text: String,
    /// The timeline time the text was read at (the playhead, or the clip's start when the
    /// playhead is outside the clip): an edit is written there, so keyframed text changes the
    /// value that is shown.
    pub at: filmcraft_time::Tick,
}

/// Every text layer of every graphic clip in `seq`, in timeline order (then lower tracks first,
/// then paint order), with its text at `at` when that falls in the clip (Source Text keyframes
/// hold), else at the clip's first frame.
pub fn graphic_texts(seq: &filmcraft_project::Sequence, at: filmcraft_time::Tick) -> Vec<GraphicText> {
    use filmcraft_project::graphic::{TEXT_LAYER, layer_indices};
    let mut out = Vec::new();
    for (ti, track) in seq.video_tracks.iter().enumerate() {
        for it in &track.items {
            let t = if it.start <= at && at < it.end() { at } else { it.start };
            let mt = it.effect_time_at(t);
            for (layer, ei) in layer_indices(&it.effects).into_iter().enumerate() {
                let Some(e) = it.effects.get(ei).filter(|e| e.effect == TEXT_LAYER) else { continue };
                let text = match e.param("text").map(|p| p.value_at(mt)) {
                    Some(filmcraft_project::ParamValue::Text(s)) => s,
                    _ => String::new(),
                };
                let name = match e.param("name").map(|p| p.value.clone()) {
                    Some(filmcraft_project::ParamValue::Text(n)) if !n.trim().is_empty() => Some(n),
                    _ => None,
                };
                out.push((ti, GraphicText { clip: it.id, layer, start: it.start, track: format!("V{}", ti + 1), name, text, at: t }));
            }
        }
    }
    out.sort_by(|(ta, a), (tb, b)| a.start.cmp(&b.start).then(ta.cmp(tb)).then(a.layer.cmp(&b.layer)));
    out.into_iter().map(|(_, g)| g).collect()
}

/// The Graphics tab (#1487): the text of every text layer in the sequence, searchable. The
/// timecode goes to the clip and selects the layer; the text edits in place.
fn graphics(app: &mut FilmcraftApp, ui: &mut egui::Ui, rect: Rect) {
    let t = app.tokens;
    let project = app.session.project.clone();
    let Some(seq) = app.session.state.active_sequence.and_then(|id| project.sequence(id)) else {
        crate::dock::placeholder(ui, rect, &t, tl!("Open a sequence to search its graphics"));
        return;
    };
    let (rate, df) = (seq.settings.frame_rate, seq.settings.drop_frame);
    let tc = |x: filmcraft_time::Tick| format_time(x, rate, df, TimeDisplay::Timecode, 48_000);
    let ph = app.session.playhead();
    let entries = graphic_texts(seq, ph);
    let mut actions: Vec<(String, Value)> = Vec::new();
    // search
    let bar = Rect::from_min_size(rect.min + vec2(10.0, 2.0), vec2(rect.width() - 20.0, 26.0));
    let skey = egui::Id::unique("text-gfx-search");
    let mut search = ui.data(|d| d.get_temp::<String>(skey)).unwrap_or_default();
    let w = 220.0f32.min(bar.width());
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(bar.min, vec2(w, 24.0))));
    let sresp = crate::widgets::search_field(&mut child, &mut search, tl!("Search"), w, &t);
    app.auto.add("text.graphics.search", sresp.rect, "Search graphics text");
    ui.data_mut(|d| d.insert_temp(skey, search.clone()));
    let q = search.to_lowercase();
    // list
    let list = Rect::from_min_max(pos2(rect.min.x + 6.0, bar.max.y + 8.0), pos2(rect.max.x - 6.0, rect.max.y - 4.0));
    ui.painter().rect_filled(list, 3.0, t.app_bg);
    let sel_clips = app.session.state.selection.clone();
    let sel_layers = app.session.state.graphic_layers.clone();
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(list.shrink(4.0)).id_salt("graphics-text-list"));
    egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt("graphics-text-scroll").show(&mut child, |ui| {
        ui.set_width(list.width() - 12.0);
        let mut shown = 0;
        for (n, g) in entries.iter().enumerate() {
            if !q.is_empty() && !g.text.to_lowercase().contains(&q) && !g.name.as_deref().unwrap_or("").to_lowercase().contains(&q) {
                continue;
            }
            shown += 1;
            let key = format!("{}.{}", g.clip.0, g.layer);
            let selected = sel_clips.contains(&g.clip) && sel_layers.contains(&g.layer);
            let fill = if selected {
                t.row_selected
            } else if n % 2 == 1 {
                t.row_alt
            } else {
                Color32::TRANSPARENT
            };
            let select = |actions: &mut Vec<(String, Value)>| {
                actions.push(("timeline.select".into(), json!({"clips": [g.clip.0]})));
                actions.push(("graphics.selectLayer".into(), json!({"clip": g.clip.0, "layers": [g.layer]})));
            };
            let frame = egui::Frame::NONE.fill(fill).inner_margin(egui::Margin::symmetric(6, 4)).corner_radius(3.0);
            let fr = frame.show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(92.0);
                        let goto = ui.add(egui::Button::new(egui::RichText::new(tc(g.start)).font(Tokens::mono(11.0)).color(t.hot_text)).frame(false));
                        app.auto.add(&format!("text.graphics.{key}.goto"), goto.rect, "Go to graphic");
                        if goto.clicked() {
                            actions.push(("playhead.set".into(), json!({"time": g.start.0})));
                            select(&mut actions);
                        }
                        let label = match &g.name {
                            Some(name) => format!("{} · {name}", g.track),
                            None => g.track.clone(),
                        };
                        ui.label(egui::RichText::new(label).size(11.0).color(t.text_dim));
                    });
                    ui.vertical(|ui| {
                        let tkey = egui::Id::unique(("gfx-text", g.clip.0, g.layer));
                        let mut buf = ui.data(|d| d.get_temp::<String>(tkey)).unwrap_or_else(|| g.text.clone());
                        let resp = crate::widgets::accessible_name(
                            ui.add(
                                egui::TextEdit::multiline(&mut buf)
                                    .id(tkey.with("te"))
                                    .desired_rows(1)
                                    .desired_width(ui.available_width())
                                    .font(Tokens::ui(12.5))
                                    .frame(egui::Frame::NONE),
                            ),
                            "Graphic text",
                        );
                        app.auto.add(&format!("text.graphics.{key}.text"), resp.rect, "Graphic text");
                        if resp.has_focus() {
                            ui.data_mut(|d| d.insert_temp(tkey, buf.clone()));
                            if !selected {
                                select(&mut actions);
                            }
                        } else {
                            ui.data_mut(|d| d.remove::<String>(tkey));
                        }
                        if resp.lost_focus() && buf != g.text {
                            actions.push(("graphics.set".into(), json!({"clip": g.clip.0, "layer": g.layer, "props": {"text": buf}, "time": g.at.0})));
                        }
                    });
                });
            });
            app.auto.add(&format!("text.graphics.{key}.row"), fr.response.rect, &g.text);
            ui.add_space(2.0);
        }
        if shown == 0 {
            ui.label(
                egui::RichText::new(if entries.is_empty() {
                    tl!("No text graphics in this sequence. Add text with the Type tool.")
                } else {
                    tl!("No matching text.")
                })
                .color(t.text_faint),
            );
        }
    });
    run(app, ui, actions);
}

/// Whether a caption is selected, so the Properties panel shows [`caption_properties`].
pub fn caption_selected(app: &FilmcraftApp) -> bool {
    app.session.active_sequence().is_some_and(|q| app.session.state.caption_selection.iter().any(|c| q.find_caption(*c).is_some()))
}

/// Caption Properties: text and timing for the first cue; appearance changes apply to every
/// selected cue without changing the track style or unselected cues.
pub fn caption_properties(app: &mut FilmcraftApp, ui: &mut egui::Ui, rect: Rect) {
    let t = app.tokens;
    let project = app.session.project.clone();
    let Some(seq) = app.session.state.active_sequence.and_then(|id| project.sequence(id)) else { return };
    let Some((track_id, c)) = app.session.state.caption_selection.iter().find_map(|id| seq.find_caption(*id)) else { return };
    let track_idx = seq.caption_tracks.iter().position(|tr| tr.id == track_id).unwrap_or(0);
    let track_name = seq.caption_tracks.get(track_idx).map(|tr| tr.name.as_str()).unwrap_or_default();
    let (rate, df) = (seq.settings.frame_rate, seq.settings.drop_frame);
    let tc = |x: filmcraft_time::Tick| format_time(x, rate, df, TimeDisplay::Timecode, 48_000);
    let mut actions: Vec<(String, Value)> = Vec::new();
    let mut bui = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(vec2(14.0, 8.0))).id_salt("props-caption"));
    egui::ScrollArea::vertical().id_salt("caption-properties-scroll").auto_shrink([false, false]).show(&mut bui, |bui| {
        let (hr, _) = bui.allocate_exact_size(vec2(bui.available_width(), 30.0), Sense::hover());
        bui.painter().text(pos2(hr.min.x, hr.center().y), Align2::LEFT_CENTER, format!("C{} · {}", track_idx + 1, track_name), Tokens::semibold(12.5), t.text);
        bui.label(egui::RichText::new(tl!("Text")).size(12.0).color(t.text_dim));
        if app.session.state.caption_selection.len() > 1 {
            bui.label("Text and timecodes below are for the first selected cue.");
        }
        let key = egui::Id::unique(("props-cap-text", c.id.0));
        let mut buf = bui.data(|d| d.get_temp::<String>(key)).unwrap_or_else(|| c.text.clone());
        let resp = crate::widgets::accessible_name(
            bui.add(egui::TextEdit::multiline(&mut buf).id(key.with("te")).desired_rows(3).desired_width(bui.available_width()).font(Tokens::ui(12.5))),
            "Caption text",
        );
        app.auto.add("properties.caption.text", resp.rect, &c.text);
        if resp.has_focus() {
            bui.data_mut(|d| d.insert_temp(key, buf.clone()));
        } else {
            bui.data_mut(|d| d.remove::<String>(key));
        }
        if resp.lost_focus() && buf != c.text {
            actions.push(("captions.setText".into(), json!({"caption": c.id.0, "text": buf})));
        }
        bui.horizontal(|ui|{
            ui.label("Drag selected captions in Program monitor");
            if ui.small_button("Reset position").clicked(){actions.push(("captions.place".into(),json!({"reset":true})));}
        });
        bui.add_space(8.0);
        for (edge, label, val) in [("in", tl!("In"), c.start), ("out", tl!("Out"), c.end())] {
            bui.horizontal(|ui| {
                ui.add_sized(vec2(70.0, 22.0), egui::Label::new(egui::RichText::new(label).size(12.0).color(t.text_dim)));
                let key = egui::Id::unique(("props-cap-tc", c.id.0, edge));
                let mut buf = ui.data(|d| d.get_temp::<String>(key)).unwrap_or_else(|| tc(val));
                let resp = crate::widgets::accessible_name(
                    ui.add(egui::TextEdit::singleline(&mut buf).id(key.with("te")).desired_width(100.0).font(Tokens::mono(11.5))),
                    if edge == "in" { "In" } else { "Out" },
                );
                app.auto.add(&format!("properties.caption.{edge}"), resp.rect, &tc(val));
                if resp.has_focus() {
                    ui.data_mut(|d| d.insert_temp(key, buf.clone()));
                } else {
                    ui.data_mut(|d| d.remove::<String>(key));
                }
                if resp.lost_focus() && buf.trim() != tc(val) {
                    let k = if edge == "in" { "startTimecode" } else { "endTimecode" };
                    actions.push(("captions.setTimes".into(), json!({"caption": c.id.0, k: buf.trim()})));
                }
            });
        }
        bui.horizontal(|ui| {
            ui.add_sized(vec2(70.0, 22.0), egui::Label::new(egui::RichText::new(tl!("Duration")).size(12.0).color(t.text_dim)));
            ui.label(egui::RichText::new(tc(c.duration)).font(Tokens::mono(11.5)).color(t.text));
        });
        bui.separator();
        if let Some(track) = seq.caption_track(track_id) {
            selected_caption_appearance(app, bui, seq, c, track, &mut actions);
        }
    });
    run(app, ui, actions);
}

fn selected_caption_appearance(
    app: &mut FilmcraftApp,
    ui: &mut egui::Ui,
    seq: &filmcraft_project::Sequence,
    first: &filmcraft_project::Caption,
    first_track: &filmcraft_project::CaptionTrack,
    actions: &mut Vec<(String, Value)>,
) {
    // Caption selections can span many timestamps. Walk the tracks once instead of looking
    // up every selected id with a linear find in its track on every UI frame.
    let selected: std::collections::HashSet<_> = app.session.state.caption_selection.iter().copied().collect();
    let base = first.effective_style(&first_track.style);
    let (mut locked, mut has_override) = (false, false);
    let mut mixed = [false; 6];
    let mut targets = Vec::with_capacity(selected.len());
    for track in &seq.caption_tracks {
        for cue in track.captions.iter().filter(|cue| selected.contains(&cue.id)) {
            targets.push(cue.id.0);
            locked |= track.locked;
            has_override |= cue.style_overrides.is_some();
            if mixed.iter().all(|v| *v) {
                continue;
            }
            let style = cue.effective_style(&track.style);
            mixed[0] |= style.font != base.font;
            mixed[1] |= style.font_style != base.font_style;
            mixed[2] |= style.size != base.size;
            mixed[3] |= style.color != base.color;
            mixed[4] |= style.background != base.background;
            mixed[5] |= style.outline != base.outline;
        }
    }
    let [mixed_fonts, mixed_font_style, mixed_size, mixed_fill, mixed_box, mixed_outline] = mixed;
    let mut set = |key: &str, value: Value| {
        let mut params = json!({"captions": targets});
        params[key] = value;
        actions.push(("captions.setCueStyle".into(), params));
    };
    ui.strong(if targets.len() == 1 { "Cue appearance".into() } else { format!("Appearance · {} cues", targets.len()) });
    if locked {
        ui.label("Unlock the selected caption tracks to change their cues.");
        return;
    }
    let label = if mixed_fonts { "Mixed fonts" } else { &base.font };
    let r = crate::legacy_dropdown::Dropdown::from_id_salt("cap-cue-font").width(ui.available_width().max(80.0) - 8.0)
        .selected_text(label).show_search_ui(ui, |ui, query, search| {
            app.auto.add("properties.caption.style.font.search", search.rect, "Search fonts");
            if !filmcraft_text::fonts::system_scanned() {
                filmcraft_text::fonts::scan_system();
            }
            for (font, _) in filmcraft_text::families().into_iter().filter(|(font, _)| !font.starts_with('.') && crate::legacy_dropdown::font_matches(font, query)) {
                let r = ui.selectable_label(!mixed_fonts && font.eq_ignore_ascii_case(&base.font), &font);
                let visible = r.rect.intersect(ui.clip_rect());
                if visible.is_positive() {
                    app.auto.add(&format!("properties.caption.style.font.option.{font}"), visible, &font);
                }
                if r.clicked() { set("font", json!(font)); ui.close(); }
            }
        });
    app.auto.add("properties.caption.style.font", r.response.rect, "Selected captions font");
    let label = if mixed_font_style { "Mixed styles" } else { &base.font_style };
    let r = egui::ComboBox::from_id_salt("cap-cue-face").width(ui.available_width().max(80.0) - 8.0)
        .selected_text(label).show_ui(ui, |ui| {
            let options = if mixed_fonts {
                vec!["Regular".into(), "Medium".into(), "SemiBold".into(), "Bold".into(), "Italic".into()]
            } else {
                filmcraft_text::families().into_iter().find(|(family, _)| family.eq_ignore_ascii_case(&base.font))
                    .map_or_else(|| vec!["Regular".into(), "SemiBold".into(), "Bold".into(), "Italic".into()], |(_, faces)| faces)
            };
            for style in options {
                if ui.selectable_label(!mixed_font_style && style.eq_ignore_ascii_case(&base.font_style), &style).clicked() {
                    set("fontStyle", json!(style));
                }
            }
        });
    app.auto.add("properties.caption.style.fontStyle", r.response.rect, "Selected captions font style");
    ui.horizontal_wrapped(|ui| {
        let mut size = base.size;
        let label = if mixed_size { "Size (mixed) " } else { "Size " };
        let r = ui.add(crate::widgets::number_drag(&mut size).range(4.0..=256.0).speed(0.5).prefix(label).suffix(" px"));
        app.auto.add("properties.caption.style.size", r.rect, "Selected captions size");
        if (r.drag_stopped() || (r.changed() && !r.dragged())) && !crate::framework::escape_pressed(ui.ctx()) {
            set("size", json!(size));
        }
        ui.label(if mixed_fill { "Fill (mixed)" } else { "Fill" });
        let [red, green, blue, alpha] = base.color;
        let mut fill = Color32::from_rgba_unmultiplied(red, green, blue, alpha);
        let r = egui::color_picker::color_edit_button_srgba(ui, &mut fill, egui::color_picker::Alpha::OnlyBlend);
        app.auto.add("properties.caption.style.fill", r.rect, "Selected captions fill");
        if r.changed() { set("color", json!(fill.to_srgba_unmultiplied())); }
    });
    ui.horizontal_wrapped(|ui| {
        let mut background = base.background;
        let label = if mixed_box { "Box (mixed)" } else { "Box" };
        let r = ui.checkbox(&mut background, label);
        app.auto.add("properties.caption.style.background", r.rect, "Selected captions background");
        if r.changed() { set("background", json!(background)); }
        let mut outline = base.outline;
        let label = if mixed_outline { "Outline (mixed) " } else { "Outline " };
        let r = ui.add(crate::widgets::number_drag(&mut outline).range(0.0..=40.0).speed(0.1).prefix(label));
        app.auto.add("properties.caption.style.outline", r.rect, "Selected captions outline");
        if (r.drag_stopped() || (r.changed() && !r.dragged())) && !crate::framework::escape_pressed(ui.ctx()) {
            set("outline", json!(outline));
        }
    });
    let r = ui.add_enabled(has_override, egui::Button::new("Use track style"));
    app.auto.add("properties.caption.style.reset", r.rect, "Reset selected captions to their track style");
    if r.clicked() { set("reset", json!(true)); }
}

/// A caption's text in reading order ([`crate::rtl::Lines`]) in place of its `TextEdit`, which
/// shows right-to-left words in logical order. A click hands focus to the `TextEdit` (`id`), so the
/// text is edited in logical order and shown in reading order again when the field loses focus.
fn reading_order(ui: &mut egui::Ui, text: &str, id: egui::Id) -> egui::Response {
    let margin = vec2(4.0, 2.0); // a TextEdit's own margin, so the text does not move on focus
    let color = ui.visuals().widgets.inactive.text_color();
    let width = ui.available_width();
    let lines = crate::rtl::Lines::new(ui.painter(), text, Tokens::ui(12.5), color, (width - 2.0 * margin.x).max(0.0));
    let (rect, resp) = ui.allocate_exact_size(vec2(width, lines.size.y + 2.0 * margin.y), Sense::click());
    lines.paint(ui.painter(), rect.shrink2(margin), color);
    if resp.clicked() {
        ui.memory_mut(|m| m.request_focus(id));
    }
    resp.on_hover_cursor(egui::CursorIcon::Text)
}

fn selected_transcript_items(app: &FilmcraftApp) -> Vec<u64> {
    let mut items: Vec<_> = app.session.active_sequence().into_iter()
        .flat_map(|q| app.session.state.selection.iter().filter_map(|id| q.find_item(*id)))
        .filter(|(_, item)| item.enabled)
        .filter_map(|(_, item)| app.session.project.resolve_media(item.item).map(|(root, _, _)| root))
        .filter(|item| app.session.project.source_streams(*item).1)
        .map(|item| item.0)
        .collect();
    items.sort_unstable();
    items.dedup();
    items
}

#[derive(Clone)]
struct TranscriptWordEdit {
    revision: u64,
    sequence: Option<filmcraft_project::ItemId>,
    index: usize,
    text: String,
    mode: &'static str,
    adjust_timing: bool,
    start_seconds: f64,
    end_seconds: f64,
}

fn transcript(app: &mut FilmcraftApp, ui: &mut egui::Ui, rect: Rect) {
    let t = app.tokens;
    if app.session.active_sequence().is_none() {
        crate::dock::placeholder(ui, rect, &t, tl!("Open a sequence to see its transcript"));
        return;
    }
    let mut actions: Vec<(String, Value)> = Vec::new();
    let selection = selected_transcript_items(app);
    let content = app.transcript_cache.content(&app.session);
    let words = &content.words;
    if words.is_empty() {
        if show_transcript_task(app, ui, rect, &mut actions) {
            run(app, ui, actions);
            return;
        }
        let c = rect.center();
        icons::paint(ui.painter(), Rect::from_center_size(c - vec2(0.0, 70.0), vec2(40.0, 40.0)), Icon::Captions, t.text_dim);
        ui.painter().text(c - vec2(0.0, 30.0), Align2::CENTER_CENTER, tl!("Transcribe"), Tokens::semibold(16.0), t.text);
        let available = filmcraft_speech_available(app);
        let note = if available {
            tl!("Speech-to-text turns the dialogue into editable text.")
        } else {
            tl!("This build has no speech-to-text; import a transcript with transcript.set.")
        };
        ui.painter().text(c - vec2(0.0, 8.0), Align2::CENTER_CENTER, note, Tokens::ui(12.0), t.text_dim);
        let r = Rect::from_center_size(c + vec2(0.0, 26.0), vec2(200.0, 26.0));
        // without speech-to-text the button is shown disabled: it looked ready and a click did
        // nothing visible (the refusal only flashed in the status bar, #2402)
        let resp = ui.interact(r, egui::Id::unique("text.transcript.generate"), if available { Sense::click() } else { Sense::hover() });
        let fill = match (available, resp.hovered()) {
            (false, _) => t.separator,
            (true, true) => t.accent_hover,
            (true, false) => t.accent,
        };
        ui.painter().rect_filled(r, 13.0, fill);
        ui.painter().text(r.center(), Align2::CENTER_CENTER, tl!("Transcribe entire sequence"), Tokens::semibold(12.0), if available { Color32::WHITE } else { t.text_dim });
        app.auto.add("text.transcript.generate", r, "Transcribe");
        if let Some(e) = app.auto.elements.last_mut() {
            e.enabled = Some(available);
        }
        if available && resp.clicked() {
            actions.push(("transcript.generateBackground".into(), json!({"sequence":true,"onlyMissing":true,"threads":speech_threads(ui)})));
        } else if !available {
            resp.on_hover_text(note);
        }
        let model = app.session.prefs.media_analysis.whisper_model.clone();
        let mut child=ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(pos2(rect.min.x+10.0,r.max.y+10.0),rect.max)).id_salt("speech-model-actions"));
        let mut low_memory = app.session.prefs.media_analysis.whisper_low_memory;
        let mut low_memory_changed = false;
        child.horizontal_wrapped(|ui| {
            let selected = ui.add_enabled(available && !selection.is_empty(), egui::Button::new("Transcribe selected clip"));
            app.auto.add("text.transcript.generateSelected", selected.rect, "Transcribe selected clip");
            if selected.on_hover_text("Transcribes the selected recording. Only its used section appears in this sequence.").clicked() {
                actions.push(("transcript.generateBackground".into(), json!({"items":selection,"onlyMissing":true,"threads":speech_threads(ui)})));
            }
            if ui.button(format!("Download {model}")).on_hover_text("Download the selected speech model once for offline use").clicked() {
                actions.push(("transcript.downloadBackground".into(),json!({"model":model})));
            }
            let mut threads=speech_threads(ui);
            ui.add(egui::Slider::new(&mut threads,1..=4).text("CPU threads"));
            ui.data_mut(|d|d.insert_temp(egui::Id::unique("speech-cpu-threads"),threads));
            low_memory_changed = ui.checkbox(&mut low_memory, tl!("Low-memory transcription"))
                .on_hover_text(tl!("Use 8-bit model weights in RAM. It uses the same download and can change recognition slightly."))
                .changed();
        });
        if low_memory_changed {
            let mut prefs = app.session.prefs.clone();
            prefs.media_analysis.whisper_low_memory = low_memory;
            if let Err(error) = app.session.set_prefs(prefs) {
                app.session.error_toast("transcript.settings", error.to_string());
            }
        }
        let local_notice = ui.data(|d| d.get_temp::<Option<(u64, String, bool)>>(egui::Id::unique(TRANSCRIPT_START_RESULT)))
            .flatten().filter(|(epoch, _, _)| *epoch == app.session.document_epoch);
        if let Some((_, notice, failure)) = local_notice {
            let color = if failure { t.danger } else { t.text_dim };
            let r = child.add(egui::Label::new(egui::RichText::new(&notice).color(color)).wrap());
            app.auto.add("text.transcript.startResult", r.rect, &notice);
        }
        run(app, ui, actions);
        return;
    }
    let sel = app.ui.transcript_sel.filter(|(a, b)| *a < words.len() && *b < words.len());
    let (sa, sb) = sel.map(|(a, b)| (a.min(b), a.max(b))).unzip();

    // ---- toolbar: search, extract / lift selection, remove fillers / pauses, captions
    let bar = Rect::from_min_size(rect.min + vec2(10.0, 2.0), vec2(rect.width() - 20.0, 26.0));
    let sw = 170.0f32.min(bar.width() * 0.4);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(bar.min, vec2(sw, 24.0))));
    let sresp = crate::widgets::search_field(&mut child, &mut app.ui.transcript_search, tl!("Search"), sw, &t);
    app.auto.add("text.transcript.search", sresp.rect, "Search transcript");
    let highlights = app.transcript_cache.highlights(&app.ui.transcript_search);
    let mut x = bar.min.x + sw + 10.0;
    let range = sel.map(|(a, b)| json!({"from": a.min(b), "to": a.max(b)}));
    let tools: [(Icon, &str, &str, bool, &str, Value); 4] = [
        (Icon::Razor, "text.transcript.extract", tl!("Extract selected text"), sel.is_some(), "transcript.extract", range.clone().unwrap_or_default()),
        (Icon::Trash, "text.transcript.lift", tl!("Lift selected text"), sel.is_some(), "transcript.lift", range.unwrap_or_default()),
        (Icon::Link, "text.transcript.removeFillers", tl!("Remove filler words"), true, "transcript.removeFillers", json!({})),
        (Icon::Captions, "text.transcript.createCaptions", tl!("Create captions"), true, "transcript.createCaptions", json!({})),
    ];
    for (icon, id, label, enabled, cmd, params) in tools {
        let r = Rect::from_min_size(pos2(x, bar.min.y), vec2(24.0, 24.0));
        if r.max.x > rect.max.x {
            break;
        }
        if tool_button(app, ui, r, icon, id, label, enabled) {
            if cmd.ends_with("extract") || cmd.ends_with("lift") {
                app.ui.transcript_sel = None;
            }
            if cmd == "transcript.removeFillers" {
                ui.data_mut(|d|d.insert_temp(egui::Id::unique("personal-filter-open"),true));
            } else if cmd == "transcript.createCaptions" {
                app.ui.text_tab = "Caption settings".into();
            } else { actions.push((cmd.into(), params)); }
        }
        x += 28.0;
    }

    let mut tools_ui = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(pos2(rect.min.x+8.0,bar.max.y+2.0),vec2(rect.width()-16.0,28.0))).id_salt("transcript-review-tools"));
    let edit_id = egui::Id::unique("transcript-word-edit");
    let mut editor = ui.data(|d| d.get_temp::<TranscriptWordEdit>(edit_id))
        .filter(|editor| editor.revision == app.session.revision && editor.sequence == app.session.state.active_sequence && editor.index < words.len());
    tools_ui.horizontal_wrapped(|ui| {
        if ui.button("Filters").clicked() { ui.data_mut(|d|d.insert_temp(egui::Id::unique("personal-filter-open"),true)); }
        let response = ui.button("Caption settings");
        app.auto.add("text.transcript.captionSettings", response.rect, "Caption settings");
        if response.clicked() { app.ui.text_tab = "Caption settings".into(); }
        let response = ui.add_enabled(sel.is_some_and(|(a,b)| a == b), egui::Button::new("Edit word"));
        app.auto.add("text.transcript.editWord", response.rect, "Edit selected transcript word");
        if response.clicked() && let Some((i, _)) = sel {
            editor = Some(TranscriptWordEdit { revision: app.session.revision, sequence: app.session.state.active_sequence, index: i, text: words[i].text.clone(), mode: "replace",
                adjust_timing: false, start_seconds: words[i].start.0 as f64 / filmcraft_time::TICKS_PER_SECOND as f64, end_seconds: words[i].end.0 as f64 / filmcraft_time::TICKS_PER_SECOND as f64 });
        }
        let response = ui.add_enabled(filmcraft_speech_available(app), egui::Button::new("Transcribe sequence"));
        if response.clicked() {
            actions.push(("transcript.generateBackground".into(), json!({"sequence":true,"onlyMissing":true,"threads":speech_threads(ui)})));
        }
        let response = ui.add_enabled(filmcraft_speech_available(app) && !selection.is_empty(), egui::Button::new("Transcribe selected clip"));
        app.auto.add("text.transcript.generateSelected", response.rect, "Transcribe selected clip");
        if response.clicked() {
            actions.push(("transcript.generateBackground".into(), json!({"items":selection,"onlyMissing":true,"threads":speech_threads(ui)})));
        }
    });
    let mut footer = tools_ui.min_rect().max.y.max(bar.max.y + 28.0);
    if let Some(draft) = &mut editor {
        tools_ui.horizontal_wrapped(|ui| {
            egui::ComboBox::from_id_salt("transcript-word-edit-mode")
                .selected_text(match draft.mode { "before" => "Insert before", "after" => "Insert after", _ => "Correct word" })
                .show_ui(ui, |ui| {
                    for (mode, label) in [("replace", "Correct word"), ("before", "Insert before"), ("after", "Insert after")] {
                        if ui.selectable_value(&mut draft.mode, mode, label).changed() {
                            draft.text = if mode == "replace" { words[draft.index].text.clone() } else { String::new() };
                        }
                    }
                });
            let field = ui.add(egui::TextEdit::singleline(&mut draft.text).desired_width(ui.available_width().min(210.0)));
            app.auto.add("text.transcript.wordEdit.input", field.rect, "Transcript text");
        });
        if draft.mode == "replace" {
            tools_ui.checkbox(&mut draft.adjust_timing, "Adjust timing");
            if draft.adjust_timing {
                tools_ui.horizontal_wrapped(|ui| {
                    let ph = app.session.playhead().0 as f64 / filmcraft_time::TICKS_PER_SECOND as f64;
                    ui.add(egui::DragValue::new(&mut draft.start_seconds).speed(0.01).fixed_decimals(3).prefix("Start: ").suffix(" s"));
                    if ui.button("Start at playhead").clicked() { draft.start_seconds = ph; }
                    ui.add(egui::DragValue::new(&mut draft.end_seconds).speed(0.01).fixed_decimals(3).prefix("End: ").suffix(" s"));
                    if ui.button("End at playhead").clicked() { draft.end_seconds = ph; }
                });
            }
        }
        let mut close = false;
        tools_ui.horizontal_wrapped(|ui| {
            let apply = ui.button("Apply text edit");
            app.auto.add("text.transcript.wordEdit.apply", apply.rect, "Apply transcript text edit");
            if apply.clicked() {
                let mut params = json!({"revision":draft.revision,"index":draft.index,"text":draft.text,"mode":draft.mode});
                if draft.adjust_timing && draft.mode == "replace" {
                    params["startSeconds"] = json!(draft.start_seconds);
                    params["endSeconds"] = json!(draft.end_seconds);
                }
                match app.session.execute("transcript.editWord", params) {
                    Ok(_) => { close = true; app.ui.transcript_sel = None; }
                    Err(error) => { app.ui.status = error.to_string(); }
                }
            }
            close |= ui.button("Cancel").clicked();
        });
        tools_ui.label("Your source audio and cuts stay unchanged. Rebuild captions from the corrected transcript if needed.");
        if close { editor = None; }
        footer = tools_ui.min_rect().max.y;
    }
    ui.data_mut(|d| if let Some(draft) = editor { d.insert_temp(edit_id, draft); } else { d.remove::<TranscriptWordEdit>(edit_id); });

    // ---- paragraphs of words
    let list = Rect::from_min_max(pos2(rect.min.x + 6.0, (footer + 6.0).min(rect.max.y)), pos2(rect.max.x - 6.0, rect.max.y - 4.0));
    if list.height() < 14.0 { run(app, ui, actions); return; }
    ui.painter().rect_filled(list, 3.0, t.app_bg);
    let ph = app.session.playhead();
    let current = filmcraft_edit::transcript::word_at(words, ph);
    let paras = &content.paragraphs;
    let rate = app.session.sequence_rate();
    let df = app.session.active_sequence().is_some_and(|q| q.settings.drop_frame);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(list.shrink(6.0)).id_salt("transcript-list"));
    egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt("transcript-scroll").show(&mut child, |ui| {
        ui.set_width(list.width() - 16.0);
        for (pi, pr) in paras.iter().enumerate() {
            let w0 = &words[pr.start];
            let head = format!("{}  {}", w0.speaker.as_deref().unwrap_or(tl!("Speaker")), format_time(w0.start, rate, df, TimeDisplay::Timecode, 48_000));
            let hr = ui.label(egui::RichText::new(head).size(11.0).color(t.text_dim).strong());
            app.auto.add(&format!("text.transcript.paragraph.{pi}"), hr.rect, "Paragraph");
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 3.0);
                for i in pr.clone() {
                    let w = &words[i];
                    let in_sel = sa.is_some_and(|a| i >= a) && sb.is_some_and(|b| i <= b);
                    let hit = highlights.get(i).copied().unwrap_or(false);
                    let mut text = egui::RichText::new(&w.text).size(13.0).color(if Some(i) == current { t.hot_text } else { t.text });
                    if in_sel {
                        text = text.background_color(t.row_selected);
                    } else if hit {
                        text = text.background_color(t.hover);
                    }
                    let resp = ui.add(egui::Label::new(text).sense(Sense::click()));
                    app.auto.add(&format!("text.transcript.word.{i}"), resp.rect, &w.text);
                    if resp.clicked() {
                        let shift = ui.input(|inp| inp.modifiers.shift);
                        app.ui.transcript_sel = Some(match (shift, sel) {
                            (true, Some((a, _))) => (a, i),
                            _ => (i, i),
                        });
                        let (a, b) = app.ui.transcript_sel.unwrap_or((i, i));
                        actions.push(("transcript.select".into(), json!({"from": a.min(b), "to": a.max(b)})));
                    }
                }
            });
            ui.add_space(8.0);
        }
    });
    run(app, ui, actions);
}

#[derive(Clone)]
struct SmartEditOptions {
    transcribe: bool,
    pauses: bool,
    fillers: bool,
    captions: bool,
    voice: bool,
    loudness: bool,
    minimum: f64,
    padding: f64,
}

impl Default for SmartEditOptions {
    fn default() -> Self {
        Self { transcribe: true, pauses: true, fillers: false, captions: true, voice: false,
            loudness: false, minimum: 0.8, padding: 0.15 }
    }
}

fn smart_edit(app: &mut FilmcraftApp, ui: &mut egui::Ui, rect: Rect) {
    let t = app.tokens;
    if app.session.active_sequence().is_none() {
        crate::dock::placeholder(ui, rect, &t, "Open a sequence to use Smart Edit");
        return;
    }
    let key = egui::Id::unique("personal-smart-edit-options");
    let mut options = ui.data(|d| d.get_temp::<SmartEditOptions>(key)).unwrap_or_default();
    let speech = filmcraft_speech_available(app);
    // Keep the primary action visible even when the options need to scroll in a short dock.
    let inner = rect.shrink(10.0);
    let error = ui.data(|d| d.get_temp::<Option<String>>(key.with("error"))).flatten();
    let mut header = ui.new_child(egui::UiBuilder::new().max_rect(inner).id_salt("personal-smart-edit-header"));
    let has_words = !app.transcript_cache.content(&app.session).words.is_empty();
    let has_audio = !filmcraft_engine::essential_sound::targets(&app.session, &Value::Null).is_empty();
    let needs_words = options.pauses || options.fillers || options.captions;
    let reason = if (options.voice || options.loudness) && !has_audio {
        Some("Select an audio clip before enabling voice enhancement or loudness.")
    } else if needs_words && !has_words && !(speech && options.transcribe) {
        Some("Transcribe or import the dialogue first. For silence only, use Fast Auto Cut below.")
    } else if !needs_words && !options.voice && !options.loudness && !(speech && options.transcribe) {
        Some("Choose at least one Smart Edit action.")
    } else {
        None
    };
    let mut apply = false;
    header.horizontal_wrapped(|ui| {
        ui.heading("Smart Edit");
        let resp = ui.add_enabled(reason.is_none(), egui::Button::new("Apply Smart Edit"));
        app.auto.add("text.smartEdit.apply", resp.rect, "Apply Smart Edit");
        apply = resp.clicked();
    });
    if let Some(message) = reason.or(error.as_deref()) {
        header.label(message);
    }
    let body_top = (header.min_rect().bottom() + 6.0).min(inner.bottom());
    let body = Rect::from_min_max(egui::pos2(inner.left(), body_top), inner.max);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(body).id_salt("personal-smart-edit"));
    child.set_clip_rect(ui.clip_rect().intersect(body));
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(&mut child, |ui| {
        let compare = ui.button("Compare takes");
        app.auto.add("text.smartEdit.compareTakes", compare.rect, "Compare takes");
        if compare.clicked(){ui.data_mut(|d|d.insert_temp(egui::Id::unique("personal-takes-open"),true));}
        let fast=ui.button("Fast Auto Cut — no transcription");
        app.auto.add("text.fastAutoCut.open",fast.rect,"Fast Auto Cut");
        if fast.clicked(){ui.data_mut(|d|d.insert_temp(egui::Id::unique("personal-silence-open"),true));}
        ui.label("Create a reversible rough cut in one step.");
        ui.separator();
        ui.add_enabled(speech, egui::Checkbox::new(&mut options.transcribe, "Transcribe missing English dialogue"));
        if !speech {
            ui.label("Speech recognition unavailable in this build; import a transcript first.");
        }
        ui.checkbox(&mut options.pauses, "Remove long pauses");
        ui.checkbox(&mut options.fillers, "Remove filler words");
        if options.pauses {
            ui.add(egui::Slider::new(&mut options.minimum, 0.04..=3.0).text("Minimum pause (s)"));
            ui.add(egui::Slider::new(&mut options.padding, 0.0..=0.5).text("Keep each side (s)"));
        }
        ui.separator();
        ui.checkbox(&mut options.captions, "Generate captions (keep existing captions)");
        ui.separator();
        ui.label("Audio — selected dialogue clips only");
        ui.checkbox(&mut options.voice, "Balanced voice enhancement");
        ui.checkbox(&mut options.loudness, "Auto-match dialogue loudness");
        ui.add_space(8.0);
        ui.label("Original media is unchanged. One Undo reverses the whole edit.");
    });
    ui.data_mut(|d| d.insert_temp(key, options.clone()));
    if apply {
        let p = json!({"transcribe": speech && options.transcribe, "pauses": options.pauses,
            "fillers": options.fillers, "captions": options.captions, "voice": options.voice,
            "loudness": options.loudness, "minSeconds": options.minimum, "keepSeconds": options.padding});
        if speech && options.transcribe {
            let result=crate::menus::invoke(app,ui.ctx(),"transcript.generateBackground",json!({"sequence":true,"onlyMissing":true,"language":"en","diarize":false,"threads":speech_threads(ui),"smartEdit":p}));
            let notice=result.err();
            if let Some(e)=&notice {app.ui.status=e.clone();}
            ui.data_mut(|d|d.insert_temp(key.with("error"),notice));
        } else {
            let result=crate::menus::invoke(app,ui.ctx(),"transcript.smartEditBackground",p);
            let notice=result.err();
            if let Some(e)=&notice {app.ui.status=e.clone();}
            ui.data_mut(|d|d.insert_temp(key.with("error"),notice));
        }
    }
}

#[derive(Clone,PartialEq)]
struct FilterSettings { pauses:bool, fillers:bool, minimum:f64, padding:f64, custom:String }
impl Default for FilterSettings {
    fn default()->Self { Self{pauses:true,fillers:true,minimum:0.8,padding:0.15,custom:filmcraft_edit::transcript::DEFAULT_FILLERS.join(", ")} }
}
#[derive(Clone)]
struct ReviewMatch { start:filmcraft_time::Tick,end:filmcraft_time::Tick,label:String,checked:bool }
#[derive(Clone,Default)]
struct FilterReview { settings:FilterSettings, cached:Option<(u64,u64,FilterSettings)>, matches:Vec<ReviewMatch> }
#[derive(Clone,PartialEq)]
struct CaptionSettings { chars:usize,words:usize,lines:usize,min:f64,max:f64,gap:i64 }
impl Default for CaptionSettings {
    fn default()->Self {Self{chars:28,words:7,lines:1,min:0.6,max:3.0,gap:1}}
}
#[derive(Clone)]
struct CaptionReview {
    settings:CaptionSettings, cached:Option<(u64,u64,CaptionSettings)>,
    replace_track:Option<(u64, u64)>,
    blocks:std::sync::Arc<Vec<filmcraft_edit::transcript::CaptionBlock>>,
    new_style: CaptionStyle,
    preview_style: CaptionStyle,
}
impl Default for CaptionReview {
    fn default() -> Self {
        let style = CaptionStyle { background: false, ..Default::default() };
        Self { settings: Default::default(), cached: None, replace_track: None, blocks: Default::default(),
            new_style: style.clone(), preview_style: style }
    }
}
fn caption_rules(o:&CaptionSettings)->filmcraft_edit::transcript::CaptionRules {
    filmcraft_edit::transcript::CaptionRules{max_chars:o.chars,lines:o.lines,
        min_duration:filmcraft_time::Tick::from_seconds_f64(o.min),
        max_duration:filmcraft_time::Tick::from_seconds_f64(o.max.max(o.min)),gap_frames:o.gap,
        ..Default::default()}
}
#[derive(Clone, Default)]
struct TakeReview {
    revision:Option<u64>,
    sequence:Option<filmcraft_project::ItemId>,
    selected_media:Vec<filmcraft_project::ItemId>,
    groups:std::sync::Arc<Vec<Vec<filmcraft_edit::transcript::TakeSentence>>>,
    choices:Vec<Option<usize>>,
    rough_cut: bool,
}
fn take_review_window(app:&mut FilmcraftApp,ctx:&egui::Context) {
    let id=egui::Id::unique("personal-takes-open");
    let mut open=ctx.data(|d|d.get_temp::<bool>(id)).unwrap_or(false);
    if !open{return;}
    let key=id.with("review");
    let mut review=ctx.data(|d|d.get_temp::<TakeReview>(key)).unwrap_or_default();
    let revision=app.session.revision;
    let sequence=app.session.state.active_sequence;
    let selection=app.session.state.project_selection.clone();
    if review.revision!=Some(revision)||review.sequence!=sequence||review.selected_media!=selection {
        review.groups=std::sync::Arc::new(filmcraft_engine::transcript::take_groups(&app.session));
        review.choices=vec![Some(0);review.groups.len()];
        review.revision=Some(revision);review.sequence=sequence;review.selected_media=selection;
    }
    let matched = review.groups.iter().filter(|group| group.len() > 1).count();
    let mut preview=None;
    let mut assemble=None;
    egui::Window::new("Smart Take Comparison").id(id.with("window")).open(&mut open).default_width(440.0).show(ctx,|ui|{
        ui.label("Transcribe your recordings first. Select them in Project, or place them in the sequence.");
        ui.horizontal(|ui| {
            let compare = ui.selectable_value(&mut review.rough_cut, false, "Compare retakes");
            app.auto.add("text.takes.compare", compare.rect, "Compare retakes");
            let rough_cut = ui.selectable_value(&mut review.rough_cut, true, "Assemble rough cut");
            app.auto.add("text.takes.roughCut", rough_cut.rect, "Assemble rough cut");
        });
        if !review.rough_cut && matched == 0 {
            let text = "No matching retakes found. Single takes are available in the rough cut.";
            let response = ui.label(text);
            app.auto.add("text.takes.noAlternatives", response.rect, text);
        } else if !review.rough_cut {
            ui.label(format!("{matched} retake groups. Unmatched lines are excluded."));
        }
        egui::ScrollArea::vertical().max_height(360.0).show(ui,|ui|{
            let mut number = 0;
            for (i,group) in review.groups.iter().enumerate(){
                if !review.rough_cut && group.len() < 2 { continue; }
                number += 1;
                ui.separator();
                ui.horizontal(|ui|{
                    let label = ui.strong(format!("{} {number}", if review.rough_cut { "Sentence" } else { "Retake group" }));
                    app.auto.add(&format!("text.takes.group.{i}"), label.rect, "Take group");
                    if group.len() == 1 { ui.label("Single take"); }
                    let mut keep=review.choices[i].is_some();
                    if ui.checkbox(&mut keep,"Include").changed(){review.choices[i]=keep.then_some(0);}
                });
                for (j,take) in group.iter().enumerate(){
                    ui.horizontal_wrapped(|ui|{
                        if review.rough_cut {
                            if ui.radio(review.choices[i]==Some(j),format!("Take {}",j+1)).clicked(){review.choices[i]=Some(j);}
                        } else { ui.label(format!("Take {}",j+1)); }
                        if ui.small_button("Preview source").clicked(){preview=Some((take.item,take.start));}
                        ui.label(&take.text);
                        if let Some(item)=app.session.project.item(take.item) {ui.small(&item.name);}
                    });
                }
            }
        });
        if review.rough_cut {
            ui.label("Creates a separate rough cut with one chosen take per included sentence.");
            let any=review.choices.iter().any(Option::is_some);
            if ui.add_enabled(any,egui::Button::new("Assemble chosen takes")).clicked() {assemble=Some(false);}
        } else {
            ui.label("Creates a separate sequence. Retakes play back-to-back, with five seconds between matched groups.");
            let any=review.groups.iter().zip(&review.choices).any(|(group, choice)| group.len()>1 && choice.is_some());
            let build = ui.add_enabled(any,egui::Button::new("Build comparison sequence"));
            app.auto.add("text.takes.buildComparison", build.rect, "Build comparison sequence");
            if let Some(element) = app.auto.elements.last_mut() { element.enabled = Some(any); }
            if build.clicked() {assemble=Some(true);}
        }
    });
    if let Some((item,start))=preview {
        if let Err(e)=app.session.execute("source.open",json!({"item":item.0})).and_then(|_|app.session.execute("source.setPlayhead",json!({"time":start.0}))){app.ui.status=e.to_string();}
    }
    if let Some(review_all)=assemble {
        match app.session.execute("transcript.assembleTakes",json!({"revision":revision,"choices":review.choices,"reviewAll":review_all})) {
            Ok(_)=>open=false,Err(e)=>app.ui.status=e.to_string(),
        }
    }
    ctx.data_mut(|d|{d.insert_temp(id,open);d.insert_temp(key,review);});
}
#[derive(Clone)]
struct SilenceOptions{threshold:f64,auto:bool,min:f64,keep:f64,checked:Vec<bool>,review:Option<(u64,usize)>}
impl Default for SilenceOptions{
    fn default()->Self{Self{threshold:-40.0,auto:false,min:0.8,keep:0.15,checked:Vec::new(),review:None}}
}
fn silence_review_window(app:&mut FilmcraftApp,ctx:&egui::Context){
    let id=egui::Id::unique("personal-silence-open");
    let mut open=ctx.data(|d|d.get_temp::<bool>(id)).unwrap_or(false);
    if !open{return;}
    let key=id.with("options");
    let mut opt=ctx.data(|d|d.get_temp::<SilenceOptions>(key)).unwrap_or_default();
    let review=app.session.silence_review.as_ref().filter(|r|r.revision==app.session.revision&&r.epoch==app.session.document_epoch&&Some(r.sequence)==app.session.state.active_sequence);
    if let Some(r)=review{
        let stamp=(r.revision,r.ranges.len());
        if opt.review!=Some(stamp){opt.checked=vec![true;r.ranges.len()];opt.review=Some(stamp);}
    }else{opt.review=None;opt.checked.clear();}
    let running=app.session.silence_job.is_some();
    let mut analyze=false;let mut apply=None;let mut seek=None;
    egui::Window::new("Fast Auto Cut").id(id.with("window")).open(&mut open).default_width(330.0).show(ctx,|ui|{
        ui.label("Select one dialogue clip. Audio level analysis needs no Whisper model.");
        ui.checkbox(&mut opt.auto,"Automatic threshold");
        if !opt.auto {ui.add(egui::Slider::new(&mut opt.threshold,-80.0..=-15.0).text("Threshold dBFS"));}
        ui.add(egui::Slider::new(&mut opt.min,0.04..=3.0).text("Minimum silence (s)"));
        ui.add(egui::Slider::new(&mut opt.keep,0.0..=0.5).text("Keep each side (s)"));
        let button=ui.add_enabled(!running,egui::Button::new("Analyze audio"));
        app.auto.add("text.fastAutoCut.analyze",button.rect,"Analyze audio");
        analyze=button.clicked();
        if let Some(error)=ui.data(|d|d.get_temp::<Option<String>>(key.with("error"))).flatten() {ui.label(error);}
        if running{ui.label("Analyzing audio — see background task progress");}
        if let Some(r)=review{
            ui.label(format!("{} proposed cuts",r.ranges.len()));
            egui::ScrollArea::vertical().max_height(220.0).show_rows(ui,25.0,r.ranges.len(),|ui,rows|{
                for i in rows{
                    let range=r.ranges[i];
                    ui.horizontal(|ui|{
                        ui.checkbox(&mut opt.checked[i],"");
                        if ui.button(format!("{:.2}s — {:.2}s",range.start.0 as f64/filmcraft_time::TICKS_PER_SECOND as f64,range.end().0 as f64/filmcraft_time::TICKS_PER_SECOND as f64)).clicked(){seek=Some(range.start);}
                    });
                }
            });
            ui.label("Review quiet speech and breaths. Ripple deletion also affects synced tracks.");
            if ui.add_enabled(opt.checked.iter().any(|b|*b),egui::Button::new("Ripple-delete selected")).clicked(){
                apply=Some(opt.checked.iter().enumerate().filter_map(|(i,b)|b.then_some(i)).collect::<Vec<_>>());
            }
        }
    });
    if let Some(t)=seek{app.session.set_playhead(t);}
    if analyze{
        let error=app.session.execute("transcript.analyzeSilence",json!({"threshold":opt.threshold,"autoThreshold":opt.auto,"minSeconds":opt.min,"keepSeconds":opt.keep})).err().map(|e|e.to_string());
        if let Some(e)=&error {app.ui.status=e.clone();}
        else {opt.review=None;opt.checked.clear();}
        ctx.data_mut(|d|d.insert_temp(key.with("error"),error));
    }else if let Some(indices)=apply{
        if let Err(e)=app.session.execute("transcript.applySilence",json!({"indices":indices})){app.ui.status=e.to_string();}
        else{open=false;}
    }
    ctx.data_mut(|d|{d.insert_temp(id,open);d.insert_temp(key,opt);});
}
pub fn review_windows(app:&mut FilmcraftApp,ctx:&egui::Context) {
    use filmcraft_edit::transcript as tx;
    use filmcraft_time::{Tick,TICKS_PER_SECOND};
    let Some(seq)=app.session.state.active_sequence else {return};
    let rev=app.session.revision;
    let rate=app.session.sequence_rate();
    take_review_window(app,ctx);
    silence_review_window(app,ctx);
    let filter_open=egui::Id::unique("personal-filter-open");
    let mut open=ctx.data(|d|d.get_temp::<bool>(filter_open)).unwrap_or(false);
    if open {
        let key=filter_open.with("review");
        let mut review=ctx.data(|d|d.get_temp::<FilterReview>(key)).unwrap_or_default();
        let mut seek=None;
        let mut apply=None;
        egui::Window::new("Transcript filters").id(filter_open.with("window")).open(&mut open).default_width(340.0).show(ctx,|ui|{
            ui.horizontal(|ui|{ui.checkbox(&mut review.settings.pauses,"Pauses");ui.checkbox(&mut review.settings.fillers,"Filler words");});
            if review.settings.pauses {
                ui.add(egui::Slider::new(&mut review.settings.minimum,0.2..=3.0).text("Minimum pause (s)"));
                ui.add(egui::Slider::new(&mut review.settings.padding,0.0..=0.5).text("Keep on each side (s)"));
            }
            if review.settings.fillers {ui.label("Filler words and phrases (comma separated)");ui.text_edit_singleline(&mut review.settings.custom);}
            let cache=(rev,seq.0,review.settings.clone());
            if review.cached.as_ref()!=Some(&cache) {
                let words=filmcraft_engine::transcript::sequence_words(&app.session);
                review.matches.clear();
                if review.settings.pauses {
                    let ranges=tx::find_pauses(&words,Tick::from_seconds_f64(review.settings.minimum),Tick::from_seconds_f64(review.settings.padding),rate);
                    review.matches.extend(ranges.into_iter().map(|r|ReviewMatch{start:r.start,end:r.end(),label:"Pause".into(),checked:true}));
                }
                if review.settings.fillers {
                    let fillers:Vec<String>=review.settings.custom.split(',').map(|s|s.trim().to_string()).filter(|s|!s.is_empty()).collect();
                    for h in tx::find_fillers(&words,&fillers) {
                        let label=words[h.clone()].iter().map(|w|w.text.as_str()).collect::<Vec<_>>().join(" ");
                        for r in tx::filler_ranges(&words,&[h],rate) {review.matches.push(ReviewMatch{start:r.start,end:r.end(),label:label.clone(),checked:true});}
                    }
                }
                review.matches.sort_by_key(|r|r.start);
                review.cached=Some(cache);
            }
            let selected=review.matches.iter().filter(|m|m.checked).count();
            ui.horizontal(|ui|{ui.label(format!("{} matches · {selected} selected",review.matches.len()));if ui.small_button("All").clicked(){for m in &mut review.matches{m.checked=true;}}if ui.small_button("None").clicked(){for m in &mut review.matches{m.checked=false;}}});
            egui::ScrollArea::vertical().max_height(240.0).show_rows(ui,28.0,review.matches.len(),|ui,rows|{
                for i in rows {let m=&mut review.matches[i];ui.horizontal(|ui|{
                    ui.checkbox(&mut m.checked,"");
                    if ui.button(format!("{} · {:.2}s",m.label,(m.end-m.start).0 as f64/TICKS_PER_SECOND as f64)).clicked(){seek=Some(m.start);}
                    if ui.small_button("Delete").clicked(){apply=Some(vec![json!({"start":m.start.0,"end":m.end.0})]);}
                });}
            });
            ui.label("Click a match to seek the actual video. Uncheck anything you want to keep.");
            if ui.add_enabled(selected>0,egui::Button::new("Ripple-delete selected")).clicked(){
                apply=Some(review.matches.iter().filter(|m|m.checked).map(|m|json!({"start":m.start.0,"end":m.end.0})).collect());
            }
        });
        ctx.data_mut(|d|{d.insert_temp(filter_open,open);d.insert_temp(key,review);});
        if let Some(t)=seek {app.session.set_playhead(t);}
        if let Some(ranges)=apply {
            if let Err(e)=app.session.execute("transcript.applyReviewedCuts",json!({"revision":rev,"sequence":seq.0,"ranges":ranges})){app.ui.status=e.to_string();}
        }
    }
}

fn caption_settings(app: &mut FilmcraftApp, ui: &mut egui::Ui, rect: Rect) {
    use filmcraft_edit::transcript as tx;
    let cap_open=egui::Id::unique("personal-caption-open");
    let ctx = ui.ctx().clone();
    let t = app.tokens;
    let Some(seq) = app.session.state.active_sequence else {
        crate::dock::placeholder(ui, rect, &t, "Open a sequence to create captions");
        return;
    };
    let rev = app.session.revision;
    let rate = app.session.sequence_rate();
    {
        let key=cap_open.with("review");
        let mut review=ctx.data(|d|d.get_temp::<CaptionReview>(key)).unwrap_or_default();
        let mut seek = None;
        let mut create = false;
        let mut destination = review.replace_track.filter(|(owner, _)| *owner == seq.0).map(|(_, track)| track);
        let tracks: Vec<_> = app.session.active_sequence().into_iter().flat_map(|q| q.caption_tracks.iter())
            .filter(|track| !track.locked)
            .map(|track| (track.id.0, track.name.clone()))
            .collect();
        destination = destination.filter(|id| tracks.iter().any(|(track, _)| track == id));
        let mut pane = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink(8.0)).id_salt("docked-caption-settings"));
        egui::ScrollArea::vertical().id_salt("caption-settings-scroll").show(&mut pane, |ui| {
            ui.horizontal(|ui| {
                if ui.small_button("Back to captions").clicked() { app.ui.text_tab = "Captions".into(); }
                ui.strong("Caption settings");
            });
            let chosen = tracks.iter().find(|(id, _)| Some(*id) == destination);
            let response = egui::ComboBox::from_id_salt("caption-generation-destination")
                .selected_text(chosen.map_or_else(|| "New caption track".into(), |(_, name)| format!("Replace {name}")))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut destination, None, "New caption track");
                    for (id, name) in &tracks {
                        let response = ui.selectable_value(&mut destination, Some(*id), format!("Replace {name}"));
                        app.auto.add(&format!("text.captionReview.replaceTrack.{id}"), response.rect, "Replace caption track");
                    }
                });
            app.auto.add("text.captionReview.destination", response.response.rect, "Caption destination");
            if destination.is_some() {
                ui.label("Replace this track's cues using the saved transcript. Track style stays; cue-specific edits are replaced. Undo restores the old cues.");
            }
            let response = ui.add_enabled(!review.blocks.is_empty(), egui::Button::new(if destination.is_some() { "Regenerate captions" } else { "Create captions" }));
            app.auto.add("text.captionReview.apply", response.rect, "Apply caption settings");
            create = response.clicked();
            let o = &mut review.settings;
            ui.add(egui::Slider::new(&mut o.chars, 10..=50).text("Characters per line"));
            ui.add(egui::Slider::new(&mut o.words, 1..=24).text("Words per caption"));
            ui.horizontal(|ui| {
                ui.label("Lines");
                ui.selectable_value(&mut o.lines, 1, "Single");
                ui.selectable_value(&mut o.lines, 2, "Double");
            });
            ui.add(egui::Slider::new(&mut o.min, 0.2..=3.0).text("Minimum duration (s)"));
            ui.add(egui::Slider::new(&mut o.max, 0.5..=8.0).text("Maximum duration (s)"));
            ui.add(egui::Slider::new(&mut o.gap, 0..=12).text("Gap (frames)"));
            let cache = (rev, seq.0, o.clone());
            if review.cached.as_ref() != Some(&cache) {
                let words = filmcraft_engine::transcript::sequence_words(&app.session);
                review.blocks = std::sync::Arc::new(tx::caption_blocks_limited(&words, &caption_rules(o), rate, o.words));
                review.cached = Some(cache);
            }
            ui.label(format!("{} captions · preview at the current playhead", review.blocks.len()));
            egui::ScrollArea::vertical().max_height(130.0).show_rows(ui, 30.0, review.blocks.len(), |ui, rows| {
                for i in rows {
                    let b = &review.blocks[i];
                    if ui.button(b.text.replace('\n', " ")).clicked() {
                        seek = Some(b.start);
                    }
                }
            });
            if destination.is_none() {
                ui.collapsing("Appearance", |ui| {
                    let style = &mut review.new_style;
                    ui.label("Font");
                    egui::ComboBox::from_id_salt("new-caption-font").selected_text(&style.font).show_ui(ui, |ui| {
                        if !filmcraft_text::fonts::system_scanned() { filmcraft_text::fonts::scan_system(); }
                        for (font, _) in filmcraft_text::families().into_iter().filter(|(font, _)| !font.starts_with('.')) {
                            ui.selectable_value(&mut style.font, font.clone(), font);
                        }
                    });
                    ui.label("Font style");
                    egui::ComboBox::from_id_salt("new-caption-face").selected_text(&style.font_style).show_ui(ui, |ui| {
                        let choices = filmcraft_text::families().into_iter().find(|(name, _)| name == &style.font)
                            .map_or_else(|| vec!["Regular".into(), "SemiBold".into(), "Bold".into()], |(_, faces)| faces);
                        for face in choices { ui.selectable_value(&mut style.font_style, face.clone(), face); }
                    });
                    ui.add(egui::Slider::new(&mut style.size, 8.0..=200.0).text("Font size"));
                    ui.horizontal(|ui| {
                        ui.label("Text color");
                        let [r, g, b, a] = style.color;
                        let mut fill = Color32::from_rgba_unmultiplied(r, g, b, a);
                        if egui::color_picker::color_edit_button_srgba(ui, &mut fill, egui::color_picker::Alpha::OnlyBlend).changed() {
                            style.color = fill.to_srgba_unmultiplied();
                        }
                    });
                    ui.checkbox(&mut style.background, "Background box");
                });
            }
        });
        review.replace_track = destination.map(|track| (seq.0, track));
        review.preview_style = destination.and_then(|track| app.session.active_sequence()?.caption_track(filmcraft_project::TrackId(track)))
            .map_or_else(|| review.new_style.clone(), |track| track.style.clone());
        let new_style = review.new_style.clone();
        let o=review.settings.clone();
        ctx.data_mut(|d| d.insert_temp(key, review));
        if let Some(t)=seek {app.session.set_playhead(t);}
        if create {
            let mut params = json!({"maxChars":o.chars,"maxWords":o.words,"lines":o.lines,"minSeconds":o.min,"maxSeconds":o.max.max(o.min),"gapFrames":o.gap});
            if let Some(track) = destination {
                params["replaceTrack"] = json!(track);
            }
            if destination.is_none() { params["newStyle"] = json!(new_style); }
            match app.session.execute("transcript.createCaptions", params) {
                Ok(value) => {
                    app.ui.text_tab = "Captions".into();
                    let count = value["captions"].as_u64().unwrap_or(0);
                    let verb = if destination.is_some() { "Regenerated" } else { "Created" };
                    app.ui.status = format!("{verb} {count} captions from the saved transcript");
                    // Reopening the settings always starts from the nondestructive destination.
                    ctx.data_mut(|d| {
                        let mut review = d.get_temp::<CaptionReview>(key).unwrap_or_default();
                        review.replace_track = None;
                        d.insert_temp(key, review);
                    });
                }
                Err(e) => {
                    app.ui.status = e.to_string();

                }
            }
        }
    }
}
/// Drag the currently visible selected caption; all selected cues get the same placement.
pub fn caption_transform_overlay(app:&mut FilmcraftApp,ui:&egui::Ui,pic:Rect){
    if app.ui.tool!=crate::state::Tool::Selection||!pic.is_positive(){return;}
    let Some(seq)=app.session.active_sequence()else{return;};
    let ph=app.session.playhead();
    let Some((track,c))=app.session.state.caption_selection.iter().filter_map(|id|seq.find_caption(*id)).find(|(_,c)|c.start<=ph&&ph<c.end())else{return;};
    let Some(tr)=seq.caption_track(track).filter(|t|!t.locked&&t.enabled)else{return;};
    let cid=c.id.0;
    let rev=app.session.revision;
    let w=seq.settings.width.max(1);let h=seq.settings.height.max(1);
    let scale=(640.0/w.max(h) as f32).min(1.0);
    let rw=(w as f32*scale).round().max(1.0) as usize;
    let rh=(h as f32*scale).round().max(1.0) as usize;
    let id=egui::Id::unique(("caption-transform",cid));
    let cache=id.with("bounds");
    let stamp=(rev,rw,rh);
    let mut bounds=ui.data(|d|d.get_temp::<((u64,usize,usize),[f32;4])>(cache)).filter(|v|v.0==stamp).map(|v|v.1);
    if bounds.is_none(){
        bounds=filmcraft_captions::burn::render_caption(c,&tr.style,rw,rh).map(|o|[o.x as f32/rw as f32,o.y as f32/rh as f32,o.w as f32/rw as f32,o.h as f32/rh as f32]);
        if let Some(b)=bounds{ui.data_mut(|d|d.insert_temp(cache,(stamp,b)));}
    }
    let Some(b)=bounds else{return;};
    let box_rect=Rect::from_min_size(pic.min+vec2(b[0]*pic.width(),b[1]*pic.height()),vec2(b[2]*pic.width(),b[3]*pic.height()));
    let r=ui.interact(box_rect.expand(5.0),id,Sense::drag()).on_hover_cursor(egui::CursorIcon::Move);
    let delta=r.drag_delta();
    let ghost=box_rect.translate(delta);
    ui.painter().rect_stroke(ghost,2.0,Stroke::new(1.5,app.tokens.accent),StrokeKind::Outside);
    if r.drag_stopped()&&!crate::framework::escape_pressed(ui.ctx()){
        let x=((ghost.center().x-pic.min.x)/pic.width()).clamp(0.0,1.0);
        let y=((ghost.min.y-pic.min.y)/pic.height()).clamp(0.0,1.0);
        if let Err(e)=app.session.execute("captions.place",json!({"x":x,"y":y})){app.ui.status=e.to_string();}
    }
}

#[derive(Clone)]
struct CaptionPreviewTexture {
    key: (u64, u64, usize, usize, usize, CaptionSettings, CaptionStyle),
    texture: egui::TextureHandle,
    bounds: [f32; 4],
}

pub fn caption_review_overlay(app:&FilmcraftApp,ui:&egui::Ui,pic:Rect) {
    let id=egui::Id::unique("personal-caption-open");
    if app.ui.text_tab != "Caption settings" || !pic.is_positive()
        || !crate::dock::LayoutExt::is_visible(&app.ui.dock, crate::dock::PanelKind::Text) { return; }
    let Some(review)=ui.data(|d|d.get_temp::<CaptionReview>(id.with("review"))) else {return};
    let Some((rev,seq,rules))=review.cached else{return};
    if rev!=app.session.revision || app.session.state.active_sequence.map(|i|i.0)!=Some(seq){return}
    let ph=app.session.playhead();
    let i=review.blocks.partition_point(|b|b.end<=ph);
    let Some(b)=review.blocks.get(i).filter(|b|b.start<=ph&&ph<b.end) else{return};
    let Some(q) = app.session.active_sequence() else { return };
    let (w, h) = (q.settings.width.max(1), q.settings.height.max(1));
    let scale = (640.0 / w.max(h) as f32).min(1.0);
    let (rw, rh) = ((w as f32 * scale).round().max(1.0) as usize, (h as f32 * scale).round().max(1.0) as usize);
    let key = (rev, seq, i, rw, rh, rules, review.preview_style.clone());
    let cache_id = id.with("texture");
    let mut cached = ui.data(|d| d.get_temp::<CaptionPreviewTexture>(cache_id)).filter(|entry| entry.key == key);
    if cached.is_none() {
        let cue = filmcraft_project::Caption {
            id: filmcraft_project::ClipId(0), start: b.start, duration: b.end - b.start, text: b.text.clone(),
            speaker: b.speaker.clone(), cue_id: None, style_overrides: None, settings: String::new(),
        };
        let Some(o) = filmcraft_captions::burn::render_caption(&cue, &review.preview_style, rw, rh) else {return};
        let mut bytes = Vec::with_capacity(o.w * o.h * 4);
        for pixel in o.px.chunks_exact(4) {
            let a = pixel[3].clamp(0.0, 1.0);
            for channel in &pixel[..3] {
                bytes.push(if a > 0.0 { filmcraft_color::linear_to_srgb_u8((*channel / a).clamp(0.0, 1.0)) } else { 0 });
            }
            bytes.push((a * 255.0).round() as u8);
        }
        let texture = ui.ctx().load_texture("caption-style-preview", egui::ColorImage::from_rgba_unmultiplied([o.w,o.h], &bytes), egui::TextureOptions::LINEAR);
        let preview = CaptionPreviewTexture { key, texture, bounds: [o.x as f32 / rw as f32, o.y as f32 / rh as f32, o.w as f32 / rw as f32, o.h as f32 / rh as f32] };
        ui.data_mut(|d| d.insert_temp(cache_id, preview.clone()));
        cached = Some(preview);
    }
    if let Some(preview) = cached {
        let [x, y, w, h] = preview.bounds;
        let dest = Rect::from_min_size(pic.min + vec2(x * pic.width(), y * pic.height()), vec2(w * pic.width(), h * pic.height()));
        ui.painter().image(preview.texture.id(), dest, Rect::from_min_max(pos2(0.0,0.0),pos2(1.0,1.0)), Color32::WHITE);
    }
}
fn speech_threads(ui:&egui::Ui)->u64 {
    ui.data(|d|d.get_temp::<u64>(egui::Id::unique("speech-cpu-threads"))).unwrap_or(2)
}
fn filmcraft_speech_available(app: &FilmcraftApp) -> bool {
    app.session.transcriber.is_some() || filmcraft_engine::transcript::speech_available()
}

/// The track style controls in `r`, wrapping onto more rows when they don't fit; returns the
/// height they took.
fn style_strip(app: &mut FilmcraftApp, ui: &mut egui::Ui, r: Rect, track_idx: usize, actions: &mut Vec<(String, Value)>) -> f32 {
    let Some(tr) = app.session.active_sequence().and_then(|q| q.caption_tracks.get(track_idx)).cloned() else { return 0.0 };
    let st = tr.style.clone();
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r).id_salt("caption-style"));
    child.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
        caption_style_actions_menu(app, ui, tr.id.0, actions);
        let resp = ui.button("Select all captions");
        app.auto.add("text.captions.selectAll", resp.rect, "Select all captions on track");
        if resp.clicked() {
            let ids: Vec<u64> = tr.captions.iter().map(|c| c.id.0).collect();
            actions.push(("captions.select".into(), json!({"captions": ids})));
        }
        let mut margin = st.margin;
        let resp = ui.add(crate::widgets::number_drag(&mut margin).range(0.0..=0.45).speed(0.002).prefix("Margin "));
        app.auto.add("text.captions.style.margin", resp.rect, "Caption track position margin");
        if !(resp.drag_stopped() && crate::framework::escape_pressed(ui.ctx()))
            && (resp.drag_stopped() || (resp.changed() && !resp.dragged()))
        {
            actions.push(("captions.setStyle".into(), json!({"track": tr.id.0, "margin": margin})));
        }
        let r =
            crate::legacy_dropdown::Dropdown::from_id_salt(("caption-font", tr.id.0)).selected_text(&st.font).width(130.0).height(400.0).show_search_ui(ui, |ui, query, search| {
                app.auto.add("text.captions.style.font.search", search.rect, "Search fonts");
                if !filmcraft_text::fonts::system_scanned() {
                    filmcraft_text::fonts::scan_system();
                }
                // names starting with '.' are macOS-private system faces (UI/fallback fonts, some without a space glyph)
                for (f, _) in filmcraft_text::families().into_iter().filter(|(f, _)| !f.starts_with('.') && crate::legacy_dropdown::font_matches(f, query)) {
                    let resp = ui.selectable_label(f.eq_ignore_ascii_case(&st.font), &f);
                    // An edge row may be only partly visible; automation must click its visible portion.
                    let visible = resp.rect.intersect(ui.clip_rect());
                    if visible.is_positive() {
                        app.auto.add(&format!("text.captions.style.font.option.{f}"), visible, &f);
                    }
                    if resp.clicked() {
                        actions.push(("captions.setStyle".into(), json!({"track": tr.id.0, "font": f})));
                        ui.close();
                    }
                }
            });
        app.auto.add("text.captions.style.font", r.response.rect, "Caption font");
        // the styles of the track's family, next to the font
        let styles = filmcraft_text::families().into_iter().find(|(f, _)| f.eq_ignore_ascii_case(&st.font)).map(|(_, v)| v).unwrap_or_default();
        let r = crate::legacy_dropdown::Dropdown::from_id_salt(("caption-font-style", tr.id.0))
            .selected_text(&st.font_style)
            .width(100.0)
            .height(300.0)
            .show_ui(ui, |ui| {
                for name in &styles {
                    let resp = ui.selectable_label(name.eq_ignore_ascii_case(&st.font_style), name);
                    let visible = resp.rect.intersect(ui.clip_rect());
                    if visible.is_positive() {
                        app.auto.add(&format!("text.captions.style.fontStyle.option.{name}"), visible, name);
                    }
                    if resp.clicked() {
                        actions.push(("captions.setStyle".into(), json!({"track": tr.id.0, "fontStyle": name})));
                    }
                }
            });
        app.auto.add("text.captions.style.fontStyle", r.response.rect, "Caption font style");
        let mut size = st.size;
        let resp = ui.add(crate::widgets::number_drag(&mut size).range(8.0..=200.0).speed(0.5).suffix(" px"));
        app.auto.add("text.captions.style.size", resp.rect, "Caption size");
        // a drag ended by Escape keeps the size it had (#580)
        let escaped = resp.drag_stopped() && crate::framework::escape_pressed(ui.ctx());
        if !escaped && (resp.drag_stopped() || (resp.changed() && !resp.dragged())) {
            actions.push(("captions.setStyle".into(), json!({"track": tr.id.0, "size": size})));
        }
        let mut col = Color32::from_rgba_unmultiplied(st.color[0], st.color[1], st.color[2], st.color[3]);
        let resp = egui::color_picker::color_edit_button_srgba(ui, &mut col, egui::color_picker::Alpha::Opaque);
        app.auto.add("text.captions.style.color", resp.rect, "Text colour");
        if resp.changed() {
            let c = col.to_srgba_unmultiplied();
            actions.push(("captions.setStyle".into(), json!({"track": tr.id.0, "color": c})));
        }
        let mut bg = st.background;
        let resp = ui.checkbox(&mut bg, tl!("Box"));
        app.auto.add("text.captions.style.background", resp.rect, "Background box");
        if resp.changed() {
            actions.push(("captions.setStyle".into(), json!({"track": tr.id.0, "background": bg})));
        }
        ui.label(egui::RichText::new(tl!("Align")).size(11.0).color(app.tokens.text_dim));
        for (a, icon_txt, name, tip) in [
            (CaptionAlign::Left, "L", "left", tl!("Align left")),
            (CaptionAlign::Center, "C", "center", tl!("Align center")),
            (CaptionAlign::Right, "R", "right", tl!("Align right")),
        ] {
            let resp = ui.selectable_label(st.align == a, icon_txt).on_hover_text(tip);
            app.auto.add(&format!("text.captions.style.align.{name}"), resp.rect, name);
            if resp.clicked() {
                actions.push(("captions.setStyle".into(), json!({"track": tr.id.0, "align": name})));
            }
        }
        ui.label(egui::RichText::new(tl!("Position")).size(11.0).color(app.tokens.text_dim));
        for (a, name, tip) in [
            (CaptionAnchor::Top, "top", tl!("Position: top")),
            (CaptionAnchor::Middle, "middle", tl!("Position: middle")),
            (CaptionAnchor::Bottom, "bottom", tl!("Position: bottom")),
        ] {
            let resp = ui.selectable_label(st.anchor == a, name[..1].to_uppercase()).on_hover_text(tip);
            app.auto.add(&format!("text.captions.style.anchor.{name}"), resp.rect, name);
            if resp.clicked() {
                actions.push(("captions.setStyle".into(), json!({"track": tr.id.0, "anchor": name})));
            }
        }
    });
    caption_style_preset_save_dialog(app, child.ctx(), actions);
    child.min_rect().height()
}

fn caption_style_actions_menu(app: &mut FilmcraftApp, ui: &mut egui::Ui, track: u64, actions: &mut Vec<(String, Value)>) {
    let menu = ui.button(tl!("Style")).on_hover_text(tl!("Caption style actions and presets"));
    app.auto.add("text.captions.style.menu", menu.rect, "Caption style actions and presets");
    egui::Popup::menu(&menu).show(|ui| {
        let copy = ui.button(tl!("Copy Track Style"));
        app.auto.add("text.captions.style.copy", copy.rect, "Copy caption track style");
        if copy.clicked() {
            actions.push(("captions.copyStyle".into(), json!({"track": track})));
        }
        let can_paste = app.session.caption_style_clipboard.is_some();
        let paste = ui.add_enabled(can_paste, egui::Button::new(tl!("Paste Track Style")));
        app.auto.add("text.captions.style.paste", paste.rect, "Paste caption track style");
        if paste.clicked() {
            actions.push(("captions.pasteStyle".into(), json!({"track": track})));
        }
        ui.separator();
        let save_as = ui.button(tl!("Save Current Style as Preset…"));
        app.auto.add("text.captions.style.preset.openSave", save_as.rect, "Save current caption style as a preset");
        if save_as.clicked() {
            ui.ctx().data_mut(|d| {
                // the track and document it was opened for: Save keeps that track's style
                d.insert_temp(egui::Id::unique("caption-style-preset-save-open"), Some((track, app.session.document_epoch)));
                d.insert_temp(egui::Id::unique("caption-style-preset-name"), String::new());
            });
        }
        let presets = app.session.caption_style_presets.all().to_vec();
        if !presets.is_empty() {
            ui.separator();
            for (index, preset) in presets.iter().enumerate() {
                ui.horizontal(|ui| {
                    let apply = ui.selectable_label(false, &preset.name);
                    app.auto.add(&format!("text.captions.style.preset.{index}.apply"), apply.rect, &preset.name);
                    if apply.clicked() {
                        actions.push(("captions.stylePreset.apply".into(), json!({"track": track, "name": preset.name})));
                    }
                    let delete = ui.small_button("×").on_hover_text(tl!("Delete preset"));
                    app.auto.add(&format!("text.captions.style.preset.{index}.delete"), delete.rect, "Delete caption style preset");
                    if delete.clicked() {
                        actions.push(("captions.stylePreset.delete".into(), json!({"name": preset.name})));
                    }
                });
            }
        }
    });
}

/// The Save Caption Style Preset dialog, bound to the track (and document) it was opened for: picking
/// another track meanwhile doesn't change what it saves, and a replaced document closes it.
fn caption_style_preset_save_dialog(app: &mut FilmcraftApp, ctx: &egui::Context, actions: &mut Vec<(String, Value)>) {
    let open_id = egui::Id::unique("caption-style-preset-save-open");
    let name_id = egui::Id::unique("caption-style-preset-name");
    let Some((track, epoch)) = ctx.data(|d| d.get_temp::<Option<(u64, u64)>>(open_id)).flatten() else { return };
    if epoch != app.session.document_epoch {
        ctx.data_mut(|d| d.insert_temp(open_id, None::<(u64, u64)>));
        return;
    }
    let mut open = true;
    let mut name = ctx.data(|d| d.get_temp::<String>(name_id)).unwrap_or_default();
    let mut close = false;
    egui::Window::new(tl!("Save Caption Style Preset"))
        .id(egui::Id::unique("caption-style-preset-save-window"))
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .show(ctx, |ui| {
            let edit = ui.add(egui::TextEdit::singleline(&mut name).hint_text(tl!("Preset name")).desired_width(240.0));
            app.auto.add("text.captions.style.preset.name", edit.rect, "Caption style preset name");
            ui.horizontal(|ui| {
                let save = ui.add_enabled(!name.trim().is_empty(), egui::Button::new(tl!("Save")));
                app.auto.add("text.captions.style.preset.save", save.rect, "Save caption style preset");
                if save.clicked() {
                    actions.push(("captions.stylePreset.save".into(), json!({"track": track, "name": name.trim()})));
                    close = true;
                    name.clear();
                }
                let cancel = ui.button(tl!("Cancel"));
                app.auto.add("text.captions.style.preset.cancel", cancel.rect, "Cancel saving caption style preset");
                if cancel.clicked() {
                    close = true;
                }
            });
        });
    if close {
        open = false;
    }
    ctx.data_mut(|d| {
        d.insert_temp(open_id, open.then_some((track, epoch)));
        d.insert_temp(name_id, name);
    });
}

const TRANSCRIPT_START_RESULT: &str = "transcript-inline-start-result";

/// Show the state of the user action in the empty Transcript panel as well as globally. A
/// missing model/invalid clip can fail before a worker exists, so show that refusal here too.
fn show_transcript_task(app: &mut FilmcraftApp, ui: &mut egui::Ui, rect: Rect, actions: &mut Vec<(String, Value)>) -> bool {
    use std::sync::atomic::Ordering;
    let Some(job) = app.session.jobs.iter().rev().find(|job| {
        !job.progress.finished.load(Ordering::Acquire)
            && (job.label.starts_with("Transcribing ") || job.label.starts_with("Downloading Whisper "))
    }).cloned() else { return false };
    let stage = crate::panels::events::job_stage(&job);
    let determinate = crate::panels::events::job_has_progress(&job, &stage);
    let t = app.tokens;
    let centre = rect.center();
    let w = (rect.width() - 20.0).clamp(20.0, 300.0);
    let body = Rect::from_center_size(centre, vec2(w, 120.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(body)
        .layout(egui::Layout::top_down(egui::Align::Center)).id_salt("transcript-active-task"));
    child.label(egui::RichText::new(&job.label).font(Tokens::semibold(16.0)).color(t.text));
    let stage = if stage.is_empty() { tl!("Starting").into() } else { stage };
    let status = if determinate { format!("{stage} · {:.0}%", job.progress.fraction().clamp(0.0, 1.0) * 100.0) } else { stage };
    let resp = child.add(egui::Label::new(egui::RichText::new(&status).color(t.text_dim)).truncate());
    resp.clone().on_hover_text(&status);
    app.auto.add("text.transcript.task", resp.rect, &status);
    child.add_space(5.0);
    let (bar, _) = child.allocate_exact_size(vec2(w, 6.0), Sense::hover());
    crate::panels::events::paint_job_bar(child.painter(), bar, t.separator, t.accent,
        determinate.then(|| job.progress.fraction()), child.input(|i| i.time));
    child.add_space(5.0);
    let cancel = child.add_enabled(!job.progress.cancel.load(Ordering::Relaxed), egui::Button::new(tl!("Cancel")));
    app.auto.add("text.transcript.task.cancel", cancel.rect, "Cancel transcription task");
    if cancel.clicked() {
        actions.push(("jobs.cancel".into(), json!({"job": job.id})));
    }
    true
}

fn run(app: &mut FilmcraftApp, ui: &egui::Ui, actions: Vec<(String, Value)>) {
    let ctx = ui.ctx().clone();
    for (cmd, p) in actions {
        let result = crate::menus::invoke(app, &ctx, &cmd, p);
        if matches!(cmd.as_str(), "transcript.generateBackground" | "transcript.downloadBackground") {
            let notice = match &result {
                Err(e) => Some((app.session.document_epoch, e.clone(), true)),
                Ok(v) if v["installed"] == Value::Bool(true) => Some((app.session.document_epoch, tl!("Speech model is already installed").to_string(), false)),
                _ => None,
            };
            ctx.data_mut(|d| d.insert_temp(egui::Id::unique(TRANSCRIPT_START_RESULT), notice));
            ctx.request_repaint();
        }
        if let Err(e) = result {
            app.ui.status = e;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Latin labels keep the 7 px per character they were laid out with; Japanese labels are as
    /// wide as they are drawn, so they no longer run into the next tab.
    #[test]
    fn tab_widths_follow_the_drawn_label() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx, &Tokens::for_kind(crate::theme::ThemeKind::default()));
        // Japanese needs a craft-fonts build or an installed font; without one there is nothing wide to measure
        if !crate::i18n::install_japanese_font(&ctx) {
            return;
        }
        let labels = ["Transcript", "Captions", "Graphics", "文字起こし", "キャプション", "グラフィックス"];
        let mut widths = Vec::new();
        for _ in 0..2 {
            // the added font is in place from the second pass
            widths.clear();
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                for label in labels {
                    widths.push(tab_text_width(ui.painter(), label));
                }
            });
            out.textures_delta.clear();
        }
        assert_eq!(widths[..3], [70.0, 56.0, 56.0], "Latin tabs keep 7 px per character");
        // 5, 6 and 7 Japanese characters of about 12.5 px each, far over the 7 px per character estimate
        for ((width, chars), label) in widths[3..].iter().zip([5.0_f32, 6.0, 7.0]).zip(&labels[3..]) {
            assert!(*width > chars * 7.0 * 1.5, "{label}: {width} px");
        }
    }
}
