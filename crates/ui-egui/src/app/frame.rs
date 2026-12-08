use super::{FilmcraftApp, Tick, Tokens, crash, header, i18n, panels, state, updates_ui, widgets};

impl FilmcraftApp {
    // ---------------------------------------------------------------- frame

    /// Settings ▸ Media ▸ Automatically refresh growing files: every *Refresh growing files every*
    /// seconds, and as soon as the window comes back to the front (after a render in another app),
    /// stamp the project's media files on a worker thread and read the changed ones again
    /// ([`filmcraft_engine::media_watch`]).
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn tick_media_refresh(&mut self, ctx: &egui::Context, now: f64) {
        if let Some(r) = self.session.poll_media_scan() {
            match r {
                Ok(r) => {
                    if let Some(n) = r["refreshed"].as_array().map(Vec::len).filter(|n| *n > 0) {
                        self.status(format!("Refreshed {n} media item(s) changed on disk"));
                    }
                }
                Err(e) => self.status(e.to_string()),
            }
        }
        let media = &self.session.prefs.media;
        let (on, every) = (media.refresh_growing_files, f64::from(media.growing_refresh_seconds.max(1)));
        let (last_key, focus_key) = (egui::Id::unique("mediaWatch.lastScan"), egui::Id::unique("mediaWatch.focused"));
        let focused = self.native_window_focused.unwrap_or(false);
        let was_focused: bool = ctx.data(|d| d.get_temp(focus_key)).unwrap_or(focused);
        ctx.data_mut(|d| d.insert_temp(focus_key, focused));
        if !on || !filmcraft_engine::media_watch::has_media_files(&self.session.project) {
            return;
        }
        let last: f64 = ctx.data(|d| d.get_temp(last_key)).unwrap_or(f64::NEG_INFINITY);
        if now - last >= every || (focused && !was_focused) {
            ctx.data_mut(|d| d.insert_temp(last_key, now));
            self.session.start_media_scan();
        }
        let wait = if self.session.media_scan.is_some() { 0.1 } else { (every - (now - last)).clamp(0.1, every) };
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait));
    }

    /// Top-level UI pass: set the language, honor the injected panic test hook, lay out header, body and status bar, and dispatch the active mode.
    pub(super) fn frame(&mut self, ui: &mut egui::Ui) {
        i18n::set_current(self.ui.language);
        if std::mem::take(&mut self.panic_next_frame) {
            crash::injected_fault("injected UI fault");
        }
        let ctx = ui.ctx().clone();
        // Text to Speech panel selection and its repaint cadence are presentation state; they do
        // not poll a background queue.
        panels::tts::follow_selection(self);
        if self.ui.tts.pending.is_some() || self.ui.tts.download_job.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        let t = self.tokens;
        let full = ui.max_rect();
        ui.painter().rect_filled(full, 0.0, t.app_bg);
        if self.ui.fullscreen_program {
            ui.painter().rect_filled(full, 0.0, egui::Color32::BLACK);
            panels::monitor::show(self, ui, full, panels::monitor::Which::Program);
            ui.ctx().set_cursor_icon(egui::CursorIcon::None);
            return;
        }
        let header_h = if self.ui.show_header { header::HEIGHT } else { 0.0 };
        let header = egui::Rect::from_min_size(full.min, egui::vec2(full.width(), header_h));
        if self.ui.show_header {
            header::show(self, ui, header);
        }
        let status_h = if self.ui.show_status_bar { 20.0 } else { 0.0 };
        let tasks_id = egui::Id::unique("background-tasks-open");
        let body = egui::Rect::from_min_max(egui::pos2(full.min.x + 1.0, header.max.y + 1.0), egui::pos2(full.max.x - 1.0, full.max.y - status_h - 2.0));
        match self.ui.mode {
            state::Mode::Edit => self.dock_area(ui, body),
            state::Mode::Import => panels::import_mode::show(self, ui, body),
            state::Mode::Export => panels::export_mode::show(self, ui, body),
        }
        // the Timeline has had its chance to place a file drop this frame; anything left stays a bin import
        self.pending_timeline_drop = None;
        panels::text::review_windows(self,&ctx);
        panels::essential_sound::reference_window(self,&ctx);
        panels::dialogs::show(self, &ctx);
        panels::file_dialogs::show_overwrite(self, &ctx);
        updates_ui::show(self, ui);
        // Even with hints hidden, a worker needs visible controls. Overlay the strip rather
        // than reflowing any workspace when a background job starts or finishes.
        let recent_task = ctx.data(|d| d.get_temp::<(f64, String)>(egui::Id::unique("background-task-result")))
            .filter(|(at, _)| self.now() - at < 8.0);
        let task_window_open = ctx.data(|d| d.get_temp::<bool>(tasks_id)).unwrap_or(false);
        if !self.ui.show_status_bar && self.running_job().is_none() && recent_task.is_none() && !task_window_open {
            return;
        }
        // Status / hint bar
        let sb = egui::Rect::from_min_max(egui::pos2(full.min.x, full.max.y - 20.0), full.max);
        ui.painter().rect_filled(sb, 0.0, t.header_bg);
        let now = ui.input(|i| i.time);
        if self.ui.status != self.status_seen.0 {
            self.status_seen = (self.ui.status.clone(), now);
        } else if !self.ui.status.is_empty() {
            if now - self.status_seen.1 > 8.0 {
                self.ui.status.clear();
            } else {
                ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
            }
        }
        // The control server's startup notice (#3436): a session that asked for `--control` must
        // be able to see that it is not serving, whenever it looks. Any real status replaces it;
        // it comes back once that clears. Each cause translates as a whole sentence, so the
        // status bar reads in the interface language throughout.
        if self.ui.status.is_empty()
            && let Some(notice) = &self.control_notice
        {
            match notice {
                crate::ControlNotice::Token => {
                    self.ui.status =
                        tl!("The control server is disabled: FILMCRAFT_CONTROL_TOKEN must contain 64 random hex characters (see docs/control-protocol.md)")
                            .into()
                }
                crate::ControlNotice::Bind { port, error } => {
                    self.ui.status = tlf!("The control server can't listen on 127.0.0.1:{port}: {error}", port = port, error = error)
                }
            }
        }
        let hint = if !self.ui.status.is_empty() { self.ui.status.clone() } else { self.hint_text() };
        // the bar goes under the text and the job's controls, so they get their own clicks
        let resp = ui.interact(sb, egui::Id::unique("status-bar"), egui::Sense::click());
        if resp.clicked() {
            self.ui.status.clear();
        }
        // Leave a predictable way to open the task history after a short job has finished.
        let mut task_window_open = task_window_open;
        let mut right = sb.max.x;
        if !self.session.jobs.is_empty() {
            let running = self.session.jobs.iter().filter(|j| !j.progress.finished.load(std::sync::atomic::Ordering::Relaxed)).count();
            let label = if running == 0 { tl!("Tasks").into() } else { format!("{} {running}", tl!("Tasks")) };
            let button_rect = egui::Rect::from_min_max(egui::pos2(right - 65.0, sb.min.y + 1.0), egui::pos2(right - 4.0, sb.max.y - 1.0));
            let mut controls = ui.new_child(egui::UiBuilder::new().max_rect(button_rect).id_salt("background-tasks-control"));
            let button = controls.add_sized(button_rect.size(), egui::Button::new(&label));
            self.auto.add("status.jobs", button.rect, &label);
            if button.on_hover_text(tl!("Background tasks")).clicked() {
                task_window_open = !task_window_open;
            }
            right = button_rect.min.x - 4.0;
        }
        let job_strip = egui::Rect::from_min_max(sb.min, egui::pos2(right, sb.max.y));
        let right = self.job_status(ui, job_strip, &t).unwrap_or(right);
        // A label, not painted text, so a path or an error can be selected and copied (#2295);
        // too long a message ends in "…" before the job's progress and shows in full on hover.
        let text = egui::Rect::from_min_max(egui::pos2(sb.min.x + 10.0, sb.min.y), egui::pos2((right - 10.0).max(sb.min.x + 10.0), sb.max.y));
        let mut row = ui.new_child(egui::UiBuilder::new().max_rect(text).id_salt("status-text").layout(egui::Layout::left_to_right(egui::Align::Center)));
        let hint = match recent_task {
            Some((_, task)) if self.ui.status.is_empty() || hint == task => task,
            Some((_, task)) => format!("{task} · {hint}"),
            None => hint,
        };
        let shown = row.add(egui::Label::new(egui::RichText::new(&hint).font(Tokens::ui(11.0)).color(t.text_dim)).selectable(true).truncate());
        self.auto.add("status.text", shown.rect, &hint);

        if task_window_open {
            egui::Window::new(tl!("Background tasks"))
                .id(egui::Id::unique("background-tasks-window"))
                .open(&mut task_window_open)
                .default_pos(egui::pos2((full.max.x - 440.0).max(full.min.x + 8.0), (full.max.y - 310.0).max(full.min.y + 35.0)))
                .default_size(egui::vec2(402.0, 220.0))
                .show(&ctx, |ui| {
                    ui.set_min_size(egui::vec2(280.0, 160.0));
                    let rect = ui.available_rect_before_wrap();
                    panels::events::progress(self, ui, rect);
                });
        }
        ctx.data_mut(|d| d.insert_temp(tasks_id, task_window_open));
    }

    /// The running job (export / render previews), if any; plays the rendered range when a preview
    /// render completes. Runs every frame, with or without the status bar.
    pub(super) fn poll_jobs(&mut self, ctx: &egui::Context) -> Option<filmcraft_engine::Job> {
        use std::sync::atomic::Ordering;
        let running = self.session.jobs.iter().rev().find(|j| !j.progress.finished.load(Ordering::Relaxed)).cloned();
        // A task may start and finish between two UI frames. Watch every terminal job,
        // not just the one that happened to be most recently active in the status bar.
        let newly_finished = ctx.data_mut(|d| {
            let seen = d.get_temp_mut_or_default::<std::collections::HashSet<u64>>(egui::Id::unique("background-tasks-finished"));
            self.session.jobs.iter().filter(|j| j.progress.finished.load(Ordering::Acquire) && seen.insert(j.id)).last().cloned()
        });
        if let Some(job) = newly_finished {
            let notice = panels::events::job_result_summary(&job);
            let now = self.now();
            ctx.data_mut(|d| d.insert_temp(egui::Id::unique("background-task-result"), (now, notice)));
            ctx.request_repaint_after(std::time::Duration::from_secs(8));
        }
        // Play after rendering previews.
        if let Some((id, from)) = self.watched_render
            && let Some(j) = self.session.jobs.iter().find(|j| j.id == id)
            && j.progress.finished.load(Ordering::Relaxed)
        {
            self.watched_render = None;
            let ok = j.progress.error.lock().map(|e| e.is_none()).unwrap_or(false);
            if ok && self.ui.play_after_render && !self.playback.playing {
                self.session.set_playhead(from);
                self.play(1.0);
            }
        }
        let job = running?;
        if job.label.starts_with("Rendering ") && !job.label.contains("audio") && self.watched_render.is_none_or(|w| w.0 != job.id) {
            let from = self.session.active_sequence().and_then(|q| q.mark_in).unwrap_or(Tick::ZERO);
            self.watched_render = Some((job.id, from));
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(150));
        Some(job)
    }

    /// The running job for drawing only; polling/play-after-render stays in logic.
    fn running_job(&self) -> Option<filmcraft_engine::Job> {
        use std::sync::atomic::Ordering;
        self.session.jobs.iter().rev().find(|j| !j.progress.finished.load(Ordering::Relaxed)).cloned()
    }

    /// Right side of the status bar: the running job (export / render previews) with a progress
    /// bar and a cancel button. Returns where it starts, if a job is running.
    fn job_status(&mut self, ui: &mut egui::Ui, sb: egui::Rect, t: &Tokens) -> Option<f32> {
        use std::sync::atomic::Ordering;
        let job = self.running_job()?;
        let f = job.progress.fraction().clamp(0.0, 1.0);
        let stage = panels::events::job_stage(&job);
        let determinate = panels::events::job_has_progress(&job, &stage);
        let cancelling = job.progress.cancel.load(Ordering::Relaxed);
        // This observation also supplies samples for the existing ETA calculation.
        let eta = determinate.then(|| job.progress.eta()).flatten();
        let cancel = egui::Rect::from_center_size(egui::pos2(sb.max.x - 14.0, sb.center().y), egui::vec2(14.0, 14.0));
        let bar_width = (sb.width() * 0.18).clamp(24.0, 120.0);
        let bar = egui::Rect::from_min_size(egui::pos2(cancel.min.x - bar_width - 8.0, sb.center().y - 3.0), egui::vec2(bar_width, 6.0));
        let p = ui.painter();
        panels::events::paint_job_bar(p, bar, t.separator, t.accent, determinate.then_some(f), ui.input(|i| i.time));
        let (now, font) = (self.now(), Tokens::ui(11.0));
        // For tasks that already encode the stage (e.g. Exporting with no specific stage),
        // keep their original compact status. Real stages replace each other immediately.
        let verb = crate::i18n::t(&job.label);
        let detail = if stage.is_empty() { String::new() } else { format!(" · {stage}") };
        let prefix = format!("{verb}…{detail}");
        let shown = match self.job_text.take().filter(|s| s.job == job.id) {
            Some(s) if s.text.starts_with(&prefix) && s.determinate == determinate
                && s.stage == stage && (s.at..s.at + panels::JobText::EVERY).contains(&now) => s,
            old => {
                let label = if determinate {
                    format!("{:.0}%{}", f * 100.0, eta.map(panels::left_text).unwrap_or_default())
                } else if stage.is_empty() { tl!("Starting").into() } else { stage.clone() };
                let text = if determinate || stage.is_empty() { format!("{prefix} {label}") } else { prefix.clone() };
                // Reserve space for duration changes; clip long filenames at a hard edge.
                let room = if determinate {
                    format!("{prefix} 100%{}", panels::left_text(std::time::Duration::from_secs(100 * 3600 - 1)))
                } else { prefix };
                let width = [&text, &room].map(|s| widgets::tabular_text(p, s, &font, t.text_dim).1).into_iter().fold(old.map_or(0.0, |o| o.width), f32::max);
                panels::JobText { job: job.id, at: now, text, label, width, stage: stage.clone(), determinate }
            }
        };
        let start = (bar.min.x - 8.0 - shown.width).max(sb.min.x + 6.0);
        let text_bounds = egui::Rect::from_min_max(egui::pos2(start, sb.min.y), egui::pos2(bar.min.x - 5.0, sb.max.y));
        let (pieces, text_width) = widgets::tabular_text(p, &shown.text, &font, t.text_dim);
        // Preserve stable tabular digits when it all fits and give long stages a readable ellipsis.
        if text_width <= text_bounds.width() {
            widgets::paint_tabular(p, egui::pos2(start, sb.center().y), pieces, t.text_dim);
        } else {
            let mut row = ui.new_child(egui::UiBuilder::new().max_rect(text_bounds).id_salt("status-job-label")
                .layout(egui::Layout::left_to_right(egui::Align::Center)));
            row.add(egui::Label::new(egui::RichText::new(&shown.text).font(font).color(t.text_dim)).truncate())
                .on_hover_text(&shown.text);
        }
        let left = shown.label.clone();
        self.auto.add("status.job.label", text_bounds, &shown.text);
        self.job_text = Some(shown);
        let resp = ui.interact(cancel, egui::Id::unique(("job-cancel", job.id)), if cancelling { egui::Sense::hover() } else { egui::Sense::click() });
        let c = if resp.hovered() && !cancelling { t.hot_text } else { t.text_dim };
        let k = 3.5;
        let p = ui.painter();
        p.line_segment([cancel.center() - egui::vec2(k, k), cancel.center() + egui::vec2(k, k)], egui::Stroke::new(1.4, c));
        p.line_segment([cancel.center() + egui::vec2(-k, k), cancel.center() + egui::vec2(k, -k)], egui::Stroke::new(1.4, c));
        self.auto.add("status.job.cancel", cancel, &format!("Cancel {}", job.label));
        if let Some(elem) = self.auto.elements.last_mut() {
            elem.enabled = Some(!cancelling);
        }
        self.auto.add("status.job.progress", bar, &left);
        if resp.on_hover_text(if cancelling { tl!("Cancelling") } else { tl!("Cancel") }).clicked() {
            job.progress.cancel.store(true, Ordering::Relaxed);
            self.watched_render = None;
            ui.ctx().request_repaint();
        }
        Some(start)
    }

    /// Contextual hint for the status bar (Premiere shows tool/gesture hints here).
    fn hint_text(&self) -> String {
        let mac = cfg!(target_os = "macos");
        match self.ui.tool {
            state::Tool::Selection if mac => {
                tl!("Click to select, or click in empty space and drag to marquee select. Use Shift, Opt, and Cmd for other options.")
            }
            state::Tool::Selection => tl!("Click to select, or click in empty space and drag to marquee select. Use Shift, Alt, and Ctrl for other options."),
            state::Tool::TrackSelectForward => tl!("Click to select all clips to the right in all tracks. Shift-click for a single track."),
            state::Tool::TrackSelectBackward => tl!("Click to select all clips to the left in all tracks. Shift-click for a single track."),
            state::Tool::Ripple => tl!("Drag an edit point to ripple trim; later clips move to keep the gap closed."),
            state::Tool::Rolling => tl!("Drag an edit point to roll it: the out of one clip and the in of the next move together."),
            state::Tool::RateStretch => tl!("Drag an edge to change the clip's speed so it fills the new duration."),
            state::Tool::Remix => tl!("Drag the edge of a music clip to remix it to the new duration at musically matching beats."),
            state::Tool::Razor => tl!("Click to split a clip. Shift-click to split all tracks."),
            state::Tool::Slip => tl!("Drag a clip to slip its source in/out without moving it."),
            state::Tool::Slide => tl!("Drag a clip to slide it between its neighbours."),
            state::Tool::Hand => tl!("Drag to scroll the timeline."),
            state::Tool::Zoom if mac => tl!("Click to zoom in; Opt-click to zoom out."),
            state::Tool::Zoom => tl!("Click to zoom in; Alt-click to zoom out."),
            _ => "",
        }
        .to_string()
    }
}

impl FilmcraftApp {
    /// The "FilmCraft hit an error" window after a caught UI panic. Automation ids:
    /// `error.dismiss`, `error.save`.
    pub(super) fn error_window(&mut self, ctx: &egui::Context) {
        let Some(msg) = self.ui_error.clone() else { return };
        let mut close = false;
        egui::Window::new(tl!("FilmCraft hit an error"))
            .id(egui::Id::unique("FilmCraft hit an error"))
            .collapsible(false)
            .resizable(false)
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(crate::widgets::dialog_center(ctx))
            .show(ctx, |ui| {
                ui.set_max_width(460.0);
                ui.label(tl!("Something went wrong while drawing the window. Your project is still open; save it to be safe."));
                ui.add_space(6.0);
                ui.label(egui::RichText::new(&msg).monospace().small());
                if let Some(p) = crash::log_path() {
                    ui.label(egui::RichText::new(tlf!("Details: {path}", path = p.display())).small());
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let s = ui.button(tl!("Save Project"));
                    self.auto.add("error.save", s.rect, "Save Project");
                    if s.clicked() {
                        let _ = crate::menus::invoke(self, ctx, "file.save", serde_json::json!({}));
                    }
                    let d = ui.button(tl!("Continue"));
                    self.auto.add("error.dismiss", d.rect, "Continue");
                    close |= d.clicked();
                });
            });
        if close {
            self.ui_error = None;
        }
    }
}

#[cfg(test)]
mod job_status_tests {
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use super::*;

    /// The status bar's export text changed on every frame, and right-aligned against the bar, so
    /// "Exporting… 46%" jumped sideways whenever the time left gained or lost a digit or its hour.
    #[test]
    fn the_job_text_changes_once_a_second_and_where_it_starts_stays_put() {
        let mut app = FilmcraftApp::new(filmcraft_engine::Session::default());
        let job = filmcraft_engine::Job { id: 7, label: "Exporting".into(), progress: Default::default(), result: Default::default() };
        let progress = job.progress.clone();
        progress.total.store(1_000_000, Ordering::Relaxed);
        progress.done.store(460_000, Ordering::Relaxed);
        app.session.jobs.push(job);
        let (ctx, t) = (egui::Context::default(), Tokens::for_kind(crate::theme::ThemeKind::Dark));
        let sb = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 24.0));
        let draw = |app: &mut FilmcraftApp, now: f64| {
            app.set_now_for_test(now);
            let mut start = None;
            ctx.run_ui(egui::RawInput::default(), |ui| start = app.job_status(ui, sb, &t)).textures_delta.clear();
            (start, app.job_text.as_ref().map(|s| s.label.clone()))
        };
        // before any estimate
        let (first, label) = draw(&mut app, 8.0);
        assert_eq!(label.as_deref(), Some("46%"));
        // 100 units a second (readings from the near future, which the real clock reading every frame
        // does not disturb): 5395 s left, over an hour
        let t0 = web_time::Instant::now() + Duration::from_secs(60);
        for i in 0..=50u64 {
            progress.done.store(460_000 + i * 10, Ordering::Relaxed);
            progress.eta_at(t0 + Duration::from_millis(i * 100));
        }
        let (start, label) = draw(&mut app, 10.0);
        assert_eq!(label.as_deref(), Some("46% · 1:29:55 left"));
        assert_eq!(start, first, "the first estimate, over an hour, starts where the text without one did");
        // a smaller total: under an hour, but not shown before a second has passed
        progress.total.store(600_000, Ordering::Relaxed);
        assert_eq!(draw(&mut app, 10.5), (start, label));
        let (later, label) = draw(&mut app, 11.0);
        assert_eq!(label.as_deref(), Some("77% · 23:15 left"));
        assert_eq!(later, start, "the shorter text starts where the longer one did");
    }
}
