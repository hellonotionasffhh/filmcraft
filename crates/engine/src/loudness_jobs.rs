//! Native GUI loudness and Smart Edit work. Analyse a private project snapshot on a worker,
//! then install the completed edit on the session thread as one undo entry. The normal
//! synchronous command contracts remain available to the CLI and control protocol.
use std::sync::{Arc, Mutex, atomic::Ordering};

use filmcraft_export::Progress;
use filmcraft_project::{ClipId, ItemId, Project, TrackItem, Transcript};
use serde_json::{Value, json};
use web_time::Instant;

use crate::{EngineError, Result, Session, commands::{bad, bool_p}, transcript::{finish_speech_job, speech_job, speech_lock}};

pub(crate) enum Operation {
    AutoMatch,
    MatchReference,
    SmartEdit { transcripts: Vec<(ItemId, Transcript)> },
}

impl Operation {
    fn command(&self) -> &'static str {
        match self {
            Self::AutoMatch => "essentialSound.autoMatch",
            Self::MatchReference => "essentialSound.matchReference",
            Self::SmartEdit { .. } => "transcript.smartEdit",
        }
    }

    fn label(&self) -> &'static str {
        match self {
            Self::AutoMatch => "Auto-Match Loudness",
            Self::MatchReference => "Match Reference Loudness",
            Self::SmartEdit { .. } => "Smart Edit",
        }
    }
}

type Output = std::result::Result<Option<Arc<Project>>, String>;

pub(crate) struct Pending {
    id: u64,
    epoch: u64,
    revision: u64,
    sequence: ItemId,
    label: &'static str,
    command: &'static str,
    started: Instant,
    output: Arc<Mutex<Option<Output>>>,
}

fn samples(item: &TrackItem, rate: u32) -> u64 {
    let rate = i64::from(rate);
    item.end().to_units_floor(rate).saturating_sub(item.start.to_units_floor(rate)).max(0) as u64
}

/// This counter is only used in a detached session on the worker. The amount is measured
/// timeline audio actually visited, not an elapsed-time animation.
pub(crate) fn count_sample_block(progress: &Progress, count: usize) -> bool {
    progress.done.fetch_add(count as u64, Ordering::Relaxed);
    !progress.cancel.load(Ordering::Relaxed)
}

pub(crate) fn stage(progress: &Progress, text: &str) {
    *speech_lock(&progress.status) = text.to_string();
}

fn measured_samples(s: &Session, p: &Value, op: &Operation, reference: Option<ClipId>) -> u64 {
    let Some(seq) = s.active_sequence() else { return 0 };
    if matches!(op, Operation::SmartEdit { .. }) && !bool_p(p, "loudness").unwrap_or(false) {
        return 0;
    }
    let ids = crate::essential_sound::targets(s, p);
    let rate = seq.settings.sample_rate.max(1);
    seq.audio_tracks.iter().flat_map(|t| &t.items).filter(|it| {
        Some(it.id) == reference || (ids.contains(&it.id) && (!matches!(op, Operation::AutoMatch) || it.essential.is_some()))
    }).map(|it| samples(it, rate)).fold(0, u64::saturating_add)
}

pub(crate) fn submit(s: &mut Session, params: Value, op: Operation, selection: Option<Vec<ClipId>>) -> Result<Value> {
    let command = op.command();
    let label = op.label();
    let sequence = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let reference = params["reference"].as_u64().map(ClipId);
    let mut state = s.state.clone();
    if let Some(selection) = selection {
        state.selection = selection;
    }
    if cfg!(target_arch = "wasm32") {
        return s.execute(command, params);
    }
    if s.loudness_job.is_some() || !s.speech_jobs.is_empty() || !s.stem_jobs.is_empty() || s.silence_job.is_some() {
        return Err(bad(command, "Finish or cancel the current audio analysis first"));
    }
    let job = speech_job(s, label.into());
    stage(&job.progress, "Starting audio analysis");
    let worker_job = job.clone();
    let result = Arc::new(Mutex::new(None));
    let output = result.clone();
    let original = s.project.clone();
    let services = s.services.clone();
    let media = s.media.clone();
    let prefs = s.prefs.clone();
    let started = Instant::now();
    let run = move || {
        let work = || -> Result<Option<Arc<Project>>> {
            // Match existing command behavior, including custom presets, clip effects, linked
            // target resolution and mono metering; never access the live mutable session here.
            let mut staged = Session::new(services);
            staged.project = original.clone();
            staged.state = state;
            staged.media = media;
            staged.prefs = prefs;
            staged.prefs.media_analysis.auto_transcribe = false;
            staged.loudness_progress = Some(worker_job.progress.clone());
            let progress = &worker_job.progress;
            if progress.cancel.load(Ordering::Relaxed) {
                return Err(EngineError::Other("Cancelled; nothing changed".into()));
            }
            progress.total.store(measured_samples(&staged, &params, &op, reference), Ordering::Relaxed);
            if let Operation::SmartEdit { transcripts } = op {
                stage(progress, "Preparing Smart Edit");
                let transcribe_only = !transcripts.is_empty() && !bool_p(&params, "pauses").unwrap_or(true)
                    && !bool_p(&params, "fillers").unwrap_or(false)
                    && !bool_p(&params, "captions").unwrap_or(true)
                    && !bool_p(&params, "voice").unwrap_or(false)
                    && !bool_p(&params, "loudness").unwrap_or(false);
                if !transcripts.is_empty() {
                    staged.edit("Transcribe", move |p, _| {
                        for (id, tx) in transcripts { p.transcripts.insert(id, Arc::new(tx)); }
                        Ok(())
                    })?;
                }
                if !transcribe_only {
                    staged.execute(command, params)?;
                }
            } else {
                staged.execute(command, params)?;
            }
            Ok((!Arc::ptr_eq(&staged.project, &original)).then_some(staged.project))
        };
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
            .map_err(|_| "Audio analysis stopped after an internal error; nothing changed".to_string())
            .and_then(|r| r.map_err(|e| e.to_string()));
        let progress = &worker_job.progress;
        // Don't declare success before the live project has accepted the edit.
        progress.total.store(0, Ordering::Relaxed);
        progress.done.store(0, Ordering::Relaxed);
        stage(progress, "Finishing");
        *speech_lock(&output) = Some(outcome);
    };
    std::thread::Builder::new().name("filmcraft-loudness".into()).spawn(run).map_err(|e| EngineError::Other(e.to_string()))?;
    let id = job.id;
    s.loudness_job = Some(Pending { id, epoch: s.document_epoch, revision: s.revision, sequence, label, command, started, output: result });
    s.jobs.push(job);
    Ok(json!({"job": id, "poll": "jobs.list", "cancel": "jobs.cancel"}))
}

pub(crate) fn poll(s: &mut Session) {
    let Some(pending) = s.loudness_job.as_ref() else { return };
    let Some(outcome) = speech_lock(&pending.output).take() else { return };
    let Some(pending) = s.loudness_job.take() else { return };
    let Some(job) = s.jobs.iter().find(|j| j.id == pending.id).cloned() else { return };
    let result = if job.progress.cancel.load(Ordering::Relaxed) {
        Err("Cancelled; nothing changed".to_string())
    } else if pending.epoch != s.document_epoch || pending.revision != s.revision || s.state.active_sequence != Some(pending.sequence) {
        Err("Timeline changed during analysis; nothing applied. Run the action again.".to_string())
    } else {
        outcome.and_then(|project| {
            if let Some(staged) = project {
                let origin = s.command_origin.replace(pending.command.into());
                let edit = s.edit(pending.label, move |p, _| { *p = Arc::unwrap_or_clone(staged); Ok(()) });
                s.command_origin = origin;
                edit.map_err(|e| e.to_string())?;
                s.fix_state();
                s.previews.live.publish_project(s.project.clone());
                s.sync_persistence();
            }
            Ok(format!("{} complete", pending.label))
        })
    };
    finish_speech_job(&job, result, pending.started.elapsed().as_secs_f64());
}
