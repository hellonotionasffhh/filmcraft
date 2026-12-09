//! Text-based editing commands (`transcript.*`): the Text panel ▸ Transcript tab.
//!
//! Transcripts belong to media items (`Project::transcripts`, media time); the sequence transcript
//! is derived from them ([`filmcraft_edit::transcript::sequence_words`]). Words of the sequence
//! transcript are addressed by index (`from`, `to`, inclusive), as `transcript.inspect` lists them.
//!
//! Speech recognition goes through a [`Transcriber`]: [`Session::transcriber`] when a host or a
//! test installed one, else the Whisper model named by `model` from `<data dir>/models` (needs the
//! engine feature `whisper`; without it `transcript.generate` fails with a clear error, and agents
//! can still bring their own transcript with `transcript.set`).

use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

use serde_json::{Value, json};

use filmcraft_edit as edit;
use filmcraft_edit::transcript::{self as tx, CaptionRules, SeqWord};
use filmcraft_project::{CaptionFormat, CaptionTrack, ClipId, ItemId, ItemKind, Project, TrackId, Transcript};
use filmcraft_speech::{Options, SpeechError, Transcriber};
use filmcraft_time::{TICKS_PER_SECOND, Tick, TimeRange};

use crate::commands::{CommandSpec, always, bad, bool_p, f64_p, has_seq, str_p, u64_p};
use crate::{EngineError, Result, Session};

type Run = fn(&mut Session, &Value) -> Result<Value>;
type Enabled = fn(&Session) -> std::result::Result<(), String>;

fn spec(id: &'static str, label: &'static str, menu: &'static [&'static str], params: &'static str, enabled: Enabled, run: Run, journal: bool) -> CommandSpec {
    CommandSpec { id, label, menu, shortcut: None, params, enabled, run, journal, named: crate::commands::NamedKeys::NONE }
}

/// Where downloaded speech models live (`<data dir>/models`).
pub fn models_dir() -> Option<std::path::PathBuf> {
    crate::autosave::default_data_dir().map(|d| d.join("models"))
}

/// Whether this build can transcribe with Whisper (feature `whisper`).
pub fn speech_available() -> bool {
    filmcraft_speech::available()
}

/// The words of the active sequence's transcript. Clips of a subclip read the transcript of the
/// subclip's media item, where `transcript.generate` and `transcript.set` store it.
pub fn sequence_words(s: &Session) -> Vec<SeqWord> {
    match s.active_sequence() {
        Some(q) => tx::sequence_words(q, &s.project.transcripts, |item| media_item(s, item)),
        None => Vec::new(),
    }
}

fn has_transcript(s: &Session) -> std::result::Result<(), String> {
    has_seq(s)?;
    if sequence_words(s).is_empty() { Err("the sequence has no transcript (Transcribe first)".into()) } else { Ok(()) }
}

fn has_transcripts(s: &Session) -> std::result::Result<(), String> {
    if s.project.transcripts.is_empty() { Err("there are no transcripts".into()) } else { Ok(()) }
}

/// Why speech-to-text can't run in this build (no installed transcriber, built without `whisper`).
pub(crate) const NO_SPEECH: &str =
    "speech-to-text is not available in this build (built without the `whisper` feature); import a transcript with transcript.set instead";

/// `transcript.generate` can run: a host installed a transcriber or the build has speech-to-text
/// (#97: it reported enabled and then always failed).
pub(crate) fn can_transcribe(s: &Session) -> std::result::Result<(), String> {
    if s.transcriber.is_some() || speech_available() { Ok(()) } else { Err(NO_SPEECH.into()) }
}

/// `transcript.downloadModel` can run: built with `speech-download` (#98).
fn can_download(_: &Session) -> std::result::Result<(), String> {
    if cfg!(feature = "speech-download") {
        Ok(())
    } else {
        Err("model downloads are not available in this build (built without the `speech-download` feature)".into())
    }
}

/// The media item behind a project item (subclips resolve to their parent).
fn media_item(s: &Session, item: ItemId) -> Option<ItemId> {
    s.project.resolve_media(item).map(|(root, _, _)| root)
}

fn ids_p(p: &Value, k: &str) -> Option<Vec<ItemId>> {
    p.get(k).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_u64).map(ItemId).collect())
}

/// Items to transcribe: `items` / `item`, else the Project panel selection, else the media of the
/// active sequence's enabled audio clips. Subclips resolve to their media; duplicates are removed.
fn targets(s: &Session, p: &Value) -> Vec<ItemId> {
    let mut raw = ids_p(p, "items").or_else(|| u64_p(p, "item").map(|i| vec![ItemId(i)])).unwrap_or_default();
    if raw.is_empty() {
        raw = s.state.project_selection.clone();
    }
    if raw.is_empty()
        && let Some(q) = s.active_sequence()
    {
        raw = q.audio_tracks.iter().flat_map(|t| t.items.iter()).filter(|it| it.enabled).map(|it| it.item).collect();
    }
    let mut out = Vec::new();
    for i in raw {
        if let Some(m) = media_item(s, i)
            && !out.contains(&m)
        {
            out.push(m);
        }
    }
    out
}

/// Mono 16 kHz audio of a media item (None: no audio).
fn item_audio(s: &Session, item: ItemId) -> Option<Vec<f32>> {
    let dur = match &s.project.item(item)?.kind {
        ItemKind::Media(m) => m.duration(),
        _ => return None,
    };
    let src = s.source(item)?;
    if !src.info().has_audio() {
        return None;
    }
    let sr = filmcraft_speech::SAMPLE_RATE;
    let len = dur.to_units_floor(sr as i64).max(0) as usize;
    let buf = src.audio(0, len, sr).ok()?;
    Some(filmcraft_speech::downmix(&buf.channels))
}

fn speech_err(e: SpeechError) -> EngineError {
    EngineError::Other(e.to_string())
}

/// The transcriber to use: the installed one, else the named catalogue model.
fn transcriber(s: &Session, p: &Value) -> Result<Arc<dyn Transcriber>> {
    if let Some(t) = &s.transcriber {
        return Ok(t.clone());
    }
    // Settings ▸ Media Analysis & Transcription ▸ Speech model
    let model = str_p(p, "model").unwrap_or(&s.prefs.media_analysis.whisper_model);
    if filmcraft_speech::models::find(model).is_none() {
        return Err(speech_err(SpeechError::UnknownModel(model.into())));
    }
    if !filmcraft_speech::available() {
        return Err(EngineError::Other(NO_SPEECH.into()));
    }
    let dir = models_dir().ok_or_else(|| EngineError::Other("no data directory for speech models".into()))?;
    filmcraft_speech::load(&dir, model).map_err(speech_err)
}

/// A speech task's result is applied only on the session thread. The snapshot prevents stale
/// media or a later manual transcript from being overwritten by a worker.
pub struct PendingSpeech {
    job: u64,
    epoch: u64,
    revision: u64,
    snapshot: Arc<Project>,
    output: Arc<std::sync::Mutex<Option<Vec<(ItemId, Transcript)>>>>,
    smart_edit: Option<Value>,
    original_selection: Vec<ClipId>,
    sequence: Option<ItemId>,
}
pub(crate) fn speech_lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
pub(crate) fn speech_job(s: &Session, label: String) -> crate::Job {
    crate::Job { id: s.jobs.iter().map(|j| j.id).max().unwrap_or(0)+1,
        label, progress: Default::default(), result: Default::default() }
}
pub(crate) fn finish_speech_job(job: &crate::Job, r: std::result::Result<String,String>, elapsed: f64) {
    use std::sync::atomic::Ordering;
    let report = match r {
        Ok(status) => {
            *speech_lock(&job.progress.status) = status;
            job.progress.done.store(job.progress.total.load(Ordering::Relaxed), Ordering::Relaxed);
            Ok(filmcraft_export::Report { path: String::new(), seconds: elapsed, ..Default::default() })
        }
        Err(e) => {
            *speech_lock(&job.progress.status) = e.clone();
            *speech_lock(&job.progress.error) = Some(e.clone());
            Err(e)
        }
    };
    *speech_lock(&job.result) = Some(report);
    job.progress.finished.store(true, Ordering::Release);
}
#[derive(Clone)]
pub struct SilenceReview{
    pub revision:u64,
    pub epoch:u64,
    pub sequence:ItemId,
    pub ranges:Vec<TimeRange>,
}
pub struct PendingSilence{
    job:u64,
    revision:u64,
    epoch:u64,
    sequence:ItemId,
    output:Arc<std::sync::Mutex<Option<Vec<TimeRange>>>>,
}
fn analyze_silence(s:&mut Session,p:&Value)->Result<Value>{
    use std::sync::atomic::Ordering;
    if speech_busy(s){return Err(EngineError::Other("Another audio analysis is running".into()));}
    let seq=s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let q=s.active_sequence().ok_or(EngineError::NoSequence)?;
    let selected=&s.state.selection;
    let selected_links:Vec<_>=q.video_tracks.iter().flat_map(|t| &t.items)
        .filter(|c|selected.contains(&c.id)).filter_map(|c|c.link).collect();
    let mut candidates=q.audio_tracks.iter().filter(|t|t.enabled)
        .flat_map(|t|&t.items).filter(|c|c.enabled);
    let clip=if selected.is_empty(){
        let first=candidates.next();
        if candidates.next().is_some(){None}else{first}
    }else{
        let mut matched=candidates.filter(|c|selected.contains(&c.id)||c.link.is_some_and(|l|selected_links.contains(&l)));
        let first=matched.next();
        if matched.next().is_some(){None}else{first}
    }.ok_or_else(||bad("transcript.analyzeSilence","Select exactly one dialogue clip with its linked audio"))?;
    if clip.reverse||clip.frame_hold.is_some()||(clip.speed-1.0).abs()>1e-9 {
        return Err(bad("transcript.analyzeSilence","Select a normal-speed, forward dialogue clip"));
    }
    let item=media_item(s,clip.item).ok_or_else(||bad("transcript.analyzeSilence","Select original dialogue media"))?;
    let provider=s.media.provider(s.project.clone(),s.services.clone());
    let sr=filmcraft_speech::SAMPLE_RATE;
    let offset=clip.source_in.to_units_floor(sr as i64).max(0);
    let n=clip.duration.to_units_floor(sr as i64).max(0) as usize;
    let start=clip.start;
    let end=clip.end();
    let rate=q.settings.frame_rate;
    let threshold=f64_p(p,"threshold").filter(|v|v.is_finite()).unwrap_or(-40.0).clamp(-80.0,-15.0) as f32;
    let min=f64_p(p,"minSeconds").filter(|v|v.is_finite()).unwrap_or(0.8).clamp(0.04,10.0);
    let keep=f64_p(p,"keepSeconds").filter(|v|v.is_finite()).unwrap_or(0.15).clamp(0.0,0.5);
    let auto=bool_p(p,"autoThreshold").unwrap_or(false);
    if n==0{return Err(bad("transcript.analyzeSilence","Empty audio range"));}
    let job=speech_job(s,"Analyzing dialogue silence".into());
    job.progress.total.store(n as u64,Ordering::Relaxed);
    let id=job.id;
    let worker=job.clone();
    let output=Arc::new(std::sync::Mutex::new(None));
    let out=output.clone();
    let run=move||{
        let started=web_time::Instant::now();
        let result=(||->std::result::Result<String,String>{
            use filmcraft_render::SourceProvider;
            *speech_lock(&worker.progress.status)="Opening dialogue audio".into();
            let src=provider.source(item).ok_or("Dialogue audio is unavailable. Relink the recording and try again.")?;
            if !src.info().has_audio(){return Err("The selected recording has no audio stream.".into());}
            let mut levels=Vec::new();
            let block=sr as usize*2;
            for pos in (0..n).step_by(block){
                if worker.progress.cancel.load(Ordering::Relaxed){return Err("Silence analysis cancelled".into());}
                let len=(n-pos).min(block);
                let audio=src.audio(offset+pos as i64,len,sr).map_err(|e|e.to_string())?;
                let frames=len.div_ceil(sr as usize/100);
                let mut db=vec![-120.0f32;frames];
                if audio.channels.is_empty(){return Err("Audio decoder returned no channels".into());}
                // Maximum RMS across channels avoids falsely detecting phase-cancelled dialogue.
                for channel in &audio.channels{
                    for (a,b) in db.iter_mut().zip(filmcraft_speech::vad::frame_db(channel)){*a=(*a).max(b);}
                }
                levels.extend(db);
                worker.progress.done.store((pos+len) as u64,Ordering::Relaxed);
                *speech_lock(&worker.progress.status)=format!("Analyzing {:.0} / {:.0} seconds",(pos+len) as f64/sr as f64,n as f64/sr as f64);
            }
            let threshold=if auto{filmcraft_speech::vad::threshold(&levels).clamp(-65.0,-30.0)}else{threshold};
            let ranges=tx::silence_ranges(&levels,threshold,min,keep,start,end,rate);
            let count=ranges.len();
            *speech_lock(&out)=Some(ranges);
            Ok(format!("{count} proposed silence cuts"))
        })();
        finish_speech_job(&worker,result,started.elapsed().as_secs_f64());
    };
    let run=crate::export_tools::guard_job(job.progress.clone(),job.result.clone(),run);
    std::thread::Builder::new().name("filmcraft-silence".into()).spawn(run).map_err(|e|EngineError::Other(e.to_string()))?;
    s.silence_review=None;
    s.silence_job=Some(PendingSilence{job:id,revision:s.revision,epoch:s.document_epoch,sequence:seq,output});
    s.jobs.push(job);
    Ok(json!({"job":id}))
}
fn poll_silence(s:&mut Session){
    use std::sync::atomic::Ordering;
    let Some(p)=s.silence_job.as_ref()else{return};
    let job=s.jobs.iter().find(|j|j.id==p.job).cloned();
    if job.as_ref().is_some_and(|j|!j.progress.finished.load(Ordering::Acquire)){return;}
    let Some(p)=s.silence_job.take()else{return};
    let Some(job)=job else{return};
    if job.progress.cancel.load(Ordering::Relaxed) || p.epoch!=s.document_epoch || p.revision!=s.revision || Some(p.sequence)!=s.state.active_sequence {
        if speech_lock(&p.output).take().is_some() {
            let message=if job.progress.cancel.load(Ordering::Relaxed) {"Silence analysis cancelled; no cuts applied"} else {"Timeline changed during analysis. Analyze audio again."};
            let elapsed=speech_lock(&job.result).as_ref().and_then(|v|v.as_ref().ok()).map_or(0.0,|v|v.seconds);
            finish_speech_job(&job,Err(message.into()),elapsed);
        }
        return;
    }
    let Some(ranges)=speech_lock(&p.output).take()else{return};
    s.silence_review=Some(SilenceReview{revision:p.revision,epoch:p.epoch,sequence:p.sequence,ranges});
}
fn apply_silence(s:&mut Session,p:&Value)->Result<Value>{
    let review=s.silence_review.as_ref().filter(|r|r.epoch==s.document_epoch&&r.revision==s.revision&&Some(r.sequence)==s.state.active_sequence)
        .ok_or_else(||bad("transcript.applySilence","Run silence analysis again: timeline changed"))?;
    let ids=p.get("indices").and_then(Value::as_array).ok_or_else(||bad("transcript.applySilence","Select cuts to remove"))?;
    let mut ranges=Vec::new();
    for v in ids{
        let i=v.as_u64().and_then(|n|usize::try_from(n).ok()).ok_or_else(||bad("transcript.applySilence","Invalid cut index"))?;
        ranges.push(*review.ranges.get(i).ok_or_else(||bad("transcript.applySilence","Invalid cut index"))?);
    }
    let result=remove_ranges(s,"Fast Auto Cut",tx::merge_ranges(ranges))?;
    s.silence_review=None;
    Ok(result)
}
fn speech_busy(s: &Session) -> bool {
    use std::sync::atomic::Ordering;
    !s.stem_jobs.is_empty() || s.silence_job.is_some() || s.loudness_job.is_some() || !s.speech_jobs.is_empty() || s.jobs.iter().any(|j| j.label.starts_with("Downloading Whisper")
        && !j.progress.finished.load(Ordering::Acquire))
}
/// GUI path: native worker, bounded parallelism, chunked decode, real recognizer progress, cancel.
/// The synchronous command remains available for scripts and tests.
fn generate_background(s: &mut Session, p: &Value) -> Result<Value> {
    use std::sync::atomic::Ordering;
    if cfg!(target_arch = "wasm32") { return generate(s,p); }
    if speech_busy(s) { return Err(EngineError::Other("A speech task is already running".into())); }
    let smart = p.get("smartEdit").cloned();
    let mut items = if smart.is_some() || bool_p(p,"sequence").unwrap_or(false) {
        s.active_sequence().map(|q| q.audio_tracks.iter().flat_map(|t| &t.items)
            .filter(|c| c.enabled).filter_map(|c| media_item(s,c.item)).collect::<BTreeSet<_>>().into_iter().collect())
            .unwrap_or_default()
    } else { targets(s,p) };
    if bool_p(p,"onlyMissing").unwrap_or(true) { items.retain(|i| !s.project.transcripts.contains_key(i)); }
    if items.is_empty() {
        return if let Some(args) = smart { smart_edit_background(s,&args) }
            else { Err(EngineError::Other("No untranscribed audio media in this sequence".into())) };
    }
    let model = str_p(p,"model").unwrap_or(&s.prefs.media_analysis.whisper_model).to_string();
    let low_memory = bool_p(p, "lowMemory").unwrap_or(s.prefs.media_analysis.whisper_low_memory);
    let installed = s.transcriber.clone();
    let dir = models_dir();
    if installed.is_none() {
        let m = filmcraft_speech::models::find(&model).ok_or_else(|| speech_err(SpeechError::UnknownModel(model.clone())))?;
        let d = dir.as_ref().ok_or_else(|| EngineError::Other("No speech model directory".into()))?;
        if !filmcraft_speech::models::installed(d,m) { return Err(speech_err(SpeechError::NotInstalled(model))); }
    }
    let opts = Options {
        language: match str_p(p, "language") {
            Some(l) => Some(l).filter(|l| !l.is_empty() && *l != "auto").map(str::to_string),
            None if s.prefs.media_analysis.language_auto_detect => None,
            None => Some(s.prefs.media_analysis.default_language.clone()),
        },
        diarize: bool_p(p, "diarize").unwrap_or(false),
        max_speakers: u64_p(p, "maxSpeakers").map(|n| n.clamp(1, 32) as usize).unwrap_or(Options::default().max_speakers),
    };
    let threads = u64_p(p,"threads").unwrap_or(2).clamp(1,8) as usize;
    let work: Vec<_> = items.into_iter().filter_map(|item| {
        let ItemKind::Media(m) = &s.project.item(item)?.kind else { return None };
        let n = m.duration().to_units_floor(filmcraft_speech::SAMPLE_RATE as i64).max(0) as usize;
        let src = s.source(item)?;
        (n>0 && src.info().has_audio()).then_some((item,n,src))
    }).collect();
    if work.is_empty() { return Err(EngineError::Other("No audio to transcribe".into())); }
    let total: u64 = work.iter().map(|(_,n,_)| *n as u64).sum();
    let job = speech_job(s,format!("Transcribing {model}"));
    job.progress.total.store(total,Ordering::Relaxed);
    *speech_lock(&job.progress.status) = "Loading speech model".into();
    let id = job.id;
    let output = Arc::new(std::sync::Mutex::new(None));
    let out = output.clone();
    let worker = job.clone();
    let run = move || {
        let started = web_time::Instant::now();
        let prog = &worker.progress;
        let result = (|| -> std::result::Result<String,String> {
            let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().map_err(|e| e.to_string())?;
            let rec = match installed {
                Some(r) => r,
                None => pool.install(|| filmcraft_speech::load_with_quantization(dir.as_deref().ok_or_else(|| SpeechError::Io("No speech model directory".into()))?, &model, low_memory)).map_err(|e|e.to_string())?,
            };
            let mut completed = Vec::new();
            let mut base = 0u64;
            let sr = filmcraft_speech::SAMPLE_RATE;
            // Decode 20 seconds at a time; keep only mono samples, not all channels of a long take.
            let block = sr as usize * 20;
            for (item,n,src) in work {
                let mut audio = Vec::with_capacity(n);
                for start in (0..n).step_by(block) {
                    if prog.cancel.load(Ordering::Relaxed) { return Err("Transcription cancelled; nothing changed".into()); }
                    *speech_lock(&prog.status) = format!("Reading audio: {:.0} / {:.0} seconds", start as f64/sr as f64, n as f64/sr as f64);
                    let len = block.min(n-start);
                    let buf = src.audio(start as i64,len,sr).map_err(|e|e.to_string())?;
                    let mono = filmcraft_speech::downmix(&buf.channels);
                    audio.extend(mono.into_iter().take(len));
                    audio.resize(start+len,0.0);
                }
                let mut callback = |fraction:f32,status:&str| {
                    prog.done.store(base+(fraction.clamp(0.0,1.0)*n as f32) as u64,Ordering::Relaxed);
                    *speech_lock(&prog.status) = status.to_string();
                    !prog.cancel.load(Ordering::Relaxed)
                };
                let mut tr = pool.install(|| rec.transcribe(&audio,&opts,&mut callback)).map_err(|e|e.to_string())?;
                if prog.cancel.load(Ordering::Relaxed) { return Err("Transcription cancelled; nothing changed".into()); }
                tr.normalize();
                completed.push((item,tr));
                base += n as u64;
                prog.done.store(base,Ordering::Relaxed);
            }
            let count:usize = completed.iter().map(|(_,t)| t.words.len()).sum();
            *speech_lock(&out) = Some(completed);
            Ok(format!("Transcribed {count} words"))
        })();
        finish_speech_job(&worker,result,started.elapsed().as_secs_f64());
    };
    let run = crate::export_tools::guard_job(job.progress.clone(),job.result.clone(),run);
    std::thread::Builder::new().name("filmcraft-speech".into()).spawn(run).map_err(|e|EngineError::Other(e.to_string()))?;
    s.speech_jobs.push(PendingSpeech { job:id,epoch:s.document_epoch,revision:s.revision,
        snapshot:s.project.clone(),output,smart_edit:smart,
        original_selection:s.state.selection.clone(),sequence:s.state.active_sequence });
    s.jobs.push(job);
    Ok(json!({"job":id}))
}
pub fn poll(s: &mut Session) {
    poll_silence(s);
    use std::sync::atomic::Ordering;
    let mut i = 0;
    while i<s.speech_jobs.len() {
        let job = s.jobs.iter().find(|j| j.id==s.speech_jobs[i].job).cloned();
        if job.as_ref().is_some_and(|j| !j.progress.finished.load(Ordering::Acquire)) { i+=1; continue; }
        let cancelled=job.as_ref().is_none_or(|j|j.progress.cancel.load(Ordering::Relaxed));
        let pending=s.speech_jobs.remove(i);
        let Some(mut done)=speech_lock(&pending.output).take() else {continue};
        let record_unapplied = |reason: String| {
            if let Some(job) = &job {
                let elapsed = speech_lock(&job.result).as_ref().and_then(|r| r.as_ref().ok()).map_or(0.0, |r| r.seconds);
                finish_speech_job(job, Err(reason), elapsed);
            }
        };
        if cancelled {
            record_unapplied("Transcription cancelled; nothing changed".into());
            continue;
        }
        if pending.epoch!=s.document_epoch {
            let reason = "Transcription discarded: project changed";
            record_unapplied(reason.into()); s.toast(reason); continue;
        }
        let unchanged=s.revision==pending.revision;
        let total=done.len();
        done.retain(|(id,_)| {
            let same_item = match (pending.snapshot.item(*id),s.project.item(*id)) {
                (Some(a),Some(b))=>serde_json::to_value(a).ok().zip(serde_json::to_value(b).ok()).is_some_and(|(a,b)|a==b),
                _=>false,
            };
            let same_transcript=match (pending.snapshot.transcripts.get(id),s.project.transcripts.get(id)) {
                (None,None)=>true,(Some(a),Some(b))=>Arc::ptr_eq(a,b),_=>false
            };
            same_item && same_transcript
        });
        if done.is_empty() {
            let reason = "Transcription discarded: source media changed";
            record_unapplied(reason.into()); s.toast(reason); continue;
        }
        let all=done.len()==total;
        let had_smart_edit = pending.smart_edit.is_some();
        if unchanged && all && pending.sequence == s.state.active_sequence
            && let Some(mut params) = pending.smart_edit
        {
            if !params.is_object() {
                params = json!({});
            }
            params["transcribe"] = json!(false);
            let operation = crate::loudness_jobs::Operation::SmartEdit { transcripts: done };
            if let Err(error) = crate::loudness_jobs::submit(s, params, operation, Some(pending.original_selection)) {
                record_unapplied(error.to_string());
                s.error_toast("transcript.smartEdit", error.to_string());
            }
            continue;
        }
        if let Err(e)=s.edit("Transcribe",move |pr,_| {
            for (id,t) in done {pr.transcripts.insert(id,Arc::new(t));} Ok(())
        }) {
            record_unapplied(e.to_string()); s.error_toast("transcript.generateBackground",e.to_string()); continue;
        }
        if had_smart_edit {
            s.toast("Transcript ready. Timeline changed during analysis; review and apply Smart Edit again.");
        } else {s.toast("Transcription ready");}
    }
}
fn download_background(s:&mut Session,p:&Value)->Result<Value> {
    #[cfg(feature="speech-download")]
    use std::sync::atomic::Ordering;
    if speech_busy(s) {return Err(EngineError::Other("A speech task is already running".into()));}
    let model=str_p(p,"model").unwrap_or(&s.prefs.media_analysis.whisper_model).to_string();
    let m=filmcraft_speech::models::find(&model).ok_or_else(||speech_err(SpeechError::UnknownModel(model.clone())))?;
    let dir=models_dir().ok_or_else(||EngineError::Other("No speech model directory".into()))?;
    if filmcraft_speech::models::installed(&dir,m) {return Ok(json!({"installed":true}));}
    #[cfg(feature="speech-download")]
    {
        let job=speech_job(s,format!("Downloading Whisper {model}"));
        job.progress.total.store(filmcraft_speech::models::missing_bytes(&dir,m),Ordering::Relaxed);
        let id=job.id;
        let worker=job.clone();
        let run=move || {
            let started=web_time::Instant::now();
            let result=filmcraft_speech::models::download(&dir,m,&mut |done,total,file| {
                worker.progress.done.store(done,Ordering::Relaxed);
                worker.progress.total.store(total,Ordering::Relaxed);
                *speech_lock(&worker.progress.status)=format!("Downloading {file}");
                !worker.progress.cancel.load(Ordering::Relaxed)
            }).map(|_|"Speech model installed".into()).map_err(|e|e.to_string());
            finish_speech_job(&worker,result,started.elapsed().as_secs_f64());
        };
        let run=crate::export_tools::guard_job(job.progress.clone(),job.result.clone(),run);
        std::thread::Builder::new().name("filmcraft-speech-download".into()).spawn(run).map_err(|e|EngineError::Other(e.to_string()))?;
        s.jobs.push(job);
        Ok(json!({"job":id}))
    }
    #[cfg(not(feature="speech-download"))]
    {let _=(m,dir); Err(EngineError::Other("Model downloading not enabled".into()))}
}

fn generate(s: &mut Session, p: &Value) -> Result<Value> {
    let items = targets(s, p);
    if items.is_empty() {
        return Err(bad("transcript.generate", "nothing to transcribe (pass `items`, select clips, or open a sequence with audio)"));
    }
    let t = transcriber(s, p)?;
    // Settings ▸ Media Analysis & Transcription: language (or auto-detect) and speaker labelling
    let ma = &s.prefs.media_analysis;
    let default_language = if ma.language_auto_detect { None } else { Some(ma.default_language.clone()) };
    let opts = Options {
        language: match str_p(p, "language") {
            Some(l) => Some(l).filter(|l| !l.is_empty() && *l != "auto").map(str::to_string),
            None => default_language,
        },
        diarize: bool_p(p, "diarize").unwrap_or(ma.speaker_labeling != "off"),
        max_speakers: u64_p(p, "maxSpeakers").map(|n| n.clamp(1, 32) as usize).unwrap_or(Options::default().max_speakers),
    };
    let mut done: Vec<(ItemId, Transcript)> = Vec::new();
    let mut skipped = Vec::new();
    for item in items {
        let Some(audio) = item_audio(s, item) else {
            skipped.push(item.0);
            continue;
        };
        let mut tr = t.transcribe(&audio, &opts, &mut |_, _| true).map_err(speech_err)?;
        tr.normalize();
        done.push((item, tr));
    }
    if done.is_empty() {
        return Err(EngineError::Other("none of the clips has audio to transcribe".into()));
    }
    let report: Vec<Value> = done
        .iter()
        .map(|(i, t)| json!({"item": i.0, "words": t.words.len(), "speakers": t.speakers.len(), "language": t.language, "source": t.source}))
        .collect();
    s.edit("Transcribe", move |pr, _| {
        for (i, t) in done {
            pr.transcripts.insert(i, Arc::new(t));
        }
        Ok(())
    })?;
    Ok(json!({"items": report, "skipped": skipped}))
}

/// Enabled audio placements, including media inside nested sequences, without recursive walks.
fn audio_placements(project: &Project) -> impl Iterator<Item = (ItemId, ClipId, ItemId)> + '_ {
    project.sequences().filter_map(|item| item.as_sequence().map(|q| (item.id, q))).flat_map(|(sequence, q)| {
        q.audio_tracks.iter().flat_map(|track| &track.items).filter(|clip| clip.enabled).map(move |clip| (sequence, clip.id, clip.item))
    })
}

/// Transcribe newly placed audio once per underlying media item. This runs after the outermost
/// editing command so every placement route shares the same scope, including paste and expansion.
pub(crate) fn auto_transcribe_sequence_clips(s: &mut Session, before: &Project) -> Result<()> {
    let old: HashSet<_> = audio_placements(before).collect();
    let items: BTreeSet<_> = audio_placements(&s.project)
        .filter(|placement| !old.contains(placement))
        .filter_map(|(_, _, item)| s.project.resolve_media(item))
        .filter(|(root, media, _)| media.info.has_audio() && !s.project.transcripts.contains_key(root))
        .map(|(root, _, _)| root.0)
        .collect();
    if items.is_empty() {
        return Ok(());
    }
    // Fold the transcript into the placement's undo step. Preserve the whole history, including
    // its bounded oldest entry and merge key; generate's own edit must not consume another slot.
    let history = s.history.clone();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| generate(s, &json!({"items": items}))))
        .unwrap_or_else(|_| Err(EngineError::Other("internal error during automatic transcription (see the crash log); the clips were placed".into())));
    s.history = history;
    result.map(|_| ())
}

fn set(s: &mut Session, p: &Value) -> Result<Value> {
    let item = u64_p(p, "item").map(ItemId).ok_or_else(|| bad("transcript.set", "`item` is required"))?;
    let item = media_item(s, item).ok_or_else(|| bad("transcript.set", "no such media item"))?;
    let v = p.get("transcript").cloned().ok_or_else(|| bad("transcript.set", "`transcript` is required"))?;
    let mut t: Transcript = serde_json::from_value(v).map_err(|e| bad("transcript.set", e.to_string()))?;
    if t.source.is_empty() {
        t.source = "imported".into();
    }
    t.normalize();
    t.check().map_err(|e| bad("transcript.set", e))?;
    let n = t.words.len();
    s.edit("Set Transcript", move |pr, _| {
        pr.transcripts.insert(item, Arc::new(t));
        Ok(())
    })?;
    Ok(json!({"item": item.0, "words": n}))
}

/// Editorial transcript changes alter project metadata only, never the recording or clip edges.
fn edit_word(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "transcript.editWord";
    if u64_p(p, "revision") != Some(s.revision) {
        return Err(bad(CMD, "the transcript changed; select the word again"));
    }
    let index = u64_p(p, "index").and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| bad(CMD, "select a transcript word"))?;
    let value = str_p(p, "text").unwrap_or("");
    if value.len() > 2048 || value.chars().any(|ch| ch.is_control() && !ch.is_whitespace()) {
        return Err(bad(CMD, "invalid transcript text"));
    }
    let pieces: Vec<_> = value.split_whitespace().map(str::to_owned).collect();
    if pieces.is_empty() || pieces.len() > 32 {
        return Err(bad(CMD, "enter between one and 32 words"));
    }
    let words = sequence_words(s);
    let anchor = words.get(index).ok_or_else(|| bad(CMD, "no such transcript word"))?;
    let (_, clip) = s.active_sequence().and_then(|q| q.find_item(anchor.clip))
        .ok_or_else(|| bad(CMD, "the selected clip is missing"))?;
    let source = s.project.transcripts.get(&anchor.item).ok_or_else(|| bad(CMD, "no saved transcript"))?;
    let prior = source.words.get(anchor.index).ok_or_else(|| bad(CMD, "the selected word is missing"))?;
    let clip_end = clip.source_in + Tick((clip.duration.0 as f64 * clip.speed).round() as i64);
    let duration = Tick::from_seconds_f64(0.23 * pieces.len() as f64);
    let mode = str_p(p, "mode").unwrap_or("replace");
    let (mut from, mut to, splice) = match mode {
        "replace" => (prior.start, prior.end, anchor.index..anchor.index + 1),
        "before" => {
            let limit = anchor.index.checked_sub(1).and_then(|i| source.words.get(i))
                .map_or(clip.source_in, |word| word.end.max(clip.source_in));
            ((prior.start - duration).max(limit), prior.start, anchor.index..anchor.index)
        }
        "after" => {
            let limit = source.words.get(anchor.index + 1).map_or(clip_end, |word| word.start.min(clip_end));
            (prior.end, (prior.end + duration).min(limit), anchor.index + 1..anchor.index + 1)
        }
        _ => return Err(bad(CMD, "unknown word edit mode")),
    };
    if p.get("startSeconds").is_some() || p.get("endSeconds").is_some() {
        if mode != "replace" {
            return Err(bad(CMD, "insert the missing words first, then adjust their timing"));
        }
        let at = |key| {
            f64_p(p, key).filter(|t| t.is_finite() && *t >= (clip.start.0 as f64 / TICKS_PER_SECOND as f64)
                && *t <= (clip.end().0 as f64 / TICKS_PER_SECOND as f64)).map(Tick::from_seconds_f64)
                .ok_or_else(|| bad(CMD, "start and end must be inside the selected clip"))
        };
        let to_source = |t: Tick| clip.source_in + Tick(((t - clip.start).0 as f64 * clip.speed).round() as i64);
        from = to_source(at("startSeconds")?).max(clip.source_in);
        to = to_source(at("endSeconds")?).min(clip_end);
        if anchor.index.checked_sub(1).and_then(|i| source.words.get(i)).is_some_and(|w| from < w.end)
            || source.words.get(anchor.index + 1).is_some_and(|w| to > w.start)
        {
            return Err(bad(CMD, "timing must not overlap the surrounding words"));
        }
    }
    if to <= from || to.0 - from.0 < pieces.len() as i64 {
        return Err(bad(CMD, "there is no room between the surrounding words; correct the existing phrase instead"));
    }
    let n = pieces.len() as i64;
    let speaker = prior.speaker;
    let boundary = |i: i64| Tick((from.0 as i128 + (to.0 as i128 - from.0 as i128) * i as i128 / n as i128) as i64);
    let mut next = (**source).clone();
    next.words.splice(splice, pieces.into_iter().enumerate().map(|(i, text)| {
        let i = i as i64;
        let mut word = filmcraft_project::Word::new(text, boundary(i), boundary(i + 1));
        word.speaker = speaker;
        word
    }));
    next.check().map_err(|e| bad(CMD, e))?;
    let item = anchor.item;
    s.edit("Edit Transcript Text", move |p, _| {
        p.transcripts.insert(item, Arc::new(next));
        Ok(())
    })?;
    Ok(json!({"words": n}))
}

fn delete(s: &mut Session, p: &Value) -> Result<Value> {
    let items: Vec<ItemId> = match ids_p(p, "items").or_else(|| u64_p(p, "item").map(|i| vec![ItemId(i)])) {
        Some(v) => v.into_iter().filter_map(|i| media_item(s, i)).collect(),
        None => s.project.transcripts.keys().copied().collect(),
    };
    let n = items.iter().filter(|i| s.project.transcripts.contains_key(i)).count();
    if n == 0 {
        return Err(EngineError::Other("no transcript to delete".into()));
    }
    s.edit("Delete Transcript", move |pr, _| {
        for i in items {
            pr.transcripts.remove(&i);
        }
        Ok(())
    })?;
    Ok(json!({"deleted": n}))
}

fn word_json(i: usize, w: &SeqWord) -> Value {
    json!({"i": i, "text": w.text, "start": w.start.0, "end": w.end.0, "speaker": w.speaker, "clip": w.clip.0, "item": w.item.0, "confidence": w.confidence})
}

fn inspect(s: &mut Session, p: &Value) -> Result<Value> {
    let words = sequence_words(s);
    let gap = Tick::from_seconds_f64(f64_p(p, "paragraphGapSeconds").unwrap_or(1.5));
    let paras: Vec<Value> = tx::paragraphs(&words, gap)
        .into_iter()
        .map(|r| {
            let text = words[r.clone()].iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
            json!({"from": r.start, "to": r.end - 1, "speaker": words[r.start].speaker, "start": words[r.start].start.0, "end": words[r.end - 1].end.0, "text": text})
        })
        .collect();
    let speakers: Vec<String> = {
        let mut v: Vec<String> = Vec::new();
        for w in &words {
            if let Some(n) = &w.speaker
                && !v.contains(n)
            {
                v.push(n.clone());
            }
        }
        v
    };
    let current = tx::word_at(&words, s.playhead());
    Ok(json!({
        "words": words.iter().enumerate().map(|(i, w)| word_json(i, w)).collect::<Vec<_>>(),
        "paragraphs": paras,
        "speakers": speakers,
        "current": current,
        "items": s.project.transcripts.iter().map(|(i, t)| json!({"item": i.0, "words": t.words.len(), "language": t.language, "source": t.source, "speakers": t.speakers.iter().map(|k| &k.name).collect::<Vec<_>>()})).collect::<Vec<_>>(),
    }))
}

fn search(s: &mut Session, p: &Value) -> Result<Value> {
    let q = str_p(p, "query").ok_or_else(|| bad("transcript.search", "`query` is required"))?;
    let words = sequence_words(s);
    let hits: Vec<Value> = tx::search(&words, q)
        .into_iter()
        .map(|r| json!({"from": r.start, "to": r.end - 1, "start": words[r.start].start.0, "end": words[r.end - 1].end.0}))
        .collect();
    Ok(json!({"matches": hits}))
}

/// Timeline range of the words `from..=to` (frame-snapped outward).
fn range_p(s: &Session, p: &Value, cmd: &str) -> Result<TimeRange> {
    let words = sequence_words(s);
    let from = u64_p(p, "from").ok_or_else(|| bad(cmd, "`from` (word index) is required"))? as usize;
    let to = u64_p(p, "to").map(|n| n as usize).unwrap_or(from);
    tx::word_range(&words, from, to, s.sequence_rate()).ok_or_else(|| bad(cmd, format!("word index out of range (the transcript has {} words)", words.len())))
}

fn range_json(r: TimeRange) -> Value {
    json!({"start": r.start.0, "end": r.end().0})
}

fn select(s: &mut Session, p: &Value) -> Result<Value> {
    let r = range_p(s, p, "transcript.select")?;
    let fd = s.sequence_rate().frame_duration();
    s.edit_sequence("Mark Transcript Selection", |q, _, _| {
        q.mark_in = Some(r.start);
        q.mark_out = Some(r.end() - fd);
        Ok(())
    })?;
    s.set_playhead(r.start);
    Ok(range_json(r))
}

fn extract_or_lift(s: &mut Session, p: &Value, extract: bool) -> Result<Value> {
    let cmd = if extract { "transcript.extract" } else { "transcript.lift" };
    let r = range_p(s, p, cmd)?;
    let tg = s.targeting().targeted;
    s.edit_sequence(if extract { "Extract Text" } else { "Lift Text" }, |q, ctx, _| {
        if extract {
            edit::extract(q, &tg, r, ctx);
        } else {
            edit::lift(q, &tg, r, ctx);
        }
        q.mark_in = None;
        q.mark_out = None;
        Ok(())
    })?;
    s.set_playhead(r.start);
    Ok(range_json(r))
}

fn rename_speaker(s: &mut Session, p: &Value) -> Result<Value> {
    let name = str_p(p, "name").map(str::trim).filter(|n| !n.is_empty()).ok_or_else(|| bad("transcript.renameSpeaker", "`name` is required"))?.to_string();
    let item = u64_p(p, "item").map(ItemId).and_then(|i| media_item(s, i));
    // `speaker`: the current name (every transcript), or an index (needs `item`)
    let (old_name, index) = match p.get("speaker") {
        Some(Value::String(n)) => (Some(n.clone()), None),
        Some(v) if v.is_u64() => (None, v.as_u64().map(|n| n as usize)),
        _ => return Err(bad("transcript.renameSpeaker", "`speaker` (name, or index with `item`) is required")),
    };
    if index.is_some() && item.is_none() {
        return Err(bad("transcript.renameSpeaker", "a speaker index needs `item`"));
    }
    let mut n = 0;
    let mut next = s.project.transcripts.clone();
    for (i, t) in next.iter_mut() {
        if item.is_some_and(|x| x != *i) {
            continue;
        }
        let tt = Arc::make_mut(t);
        for (k, sp) in tt.speakers.iter_mut().enumerate() {
            if old_name.as_ref().is_some_and(|o| *o == sp.name) || index == Some(k) {
                sp.name = name.clone();
                n += 1;
            }
        }
    }
    if n == 0 {
        return Err(EngineError::Other("no such speaker".into()));
    }
    s.edit("Rename Speaker", move |pr, _| {
        pr.transcripts = next;
        Ok(())
    })?;
    Ok(json!({"renamed": n}))
}

fn remove_ranges(s: &mut Session, label: &str, ranges: Vec<TimeRange>) -> Result<Value> {
    let n = ranges.len();
    if n == 0 {
        return Ok(json!({"removed": 0, "ticks": 0}));
    }
    let total = s.edit_sequence(label, |q, ctx, _| Ok(tx::ripple_delete_ranges(q, ranges, ctx)))?;
    Ok(json!({"removed": n, "ticks": total.0, "seconds": total.0 as f64 / TICKS_PER_SECOND as f64}))
}

fn apply_reviewed_cuts(s: &mut Session,p:&Value)->Result<Value> {
    if u64_p(p,"revision") != Some(s.revision) || u64_p(p,"sequence") != s.state.active_sequence.map(|id|id.0) {
        return Err(bad("transcript.applyReviewedCuts","Timeline changed; refresh the filter before deleting"));
    }
    let values=p.get("ranges").and_then(Value::as_array).ok_or_else(||bad("transcript.applyReviewedCuts","No selected cuts"))?;
    let mut ranges=Vec::new();
    for v in values {
        let start=v.get("start").and_then(Value::as_i64).map(Tick).ok_or_else(||bad("transcript.applyReviewedCuts","Missing start"))?;
        let end=v.get("end").and_then(Value::as_i64).map(Tick).ok_or_else(||bad("transcript.applyReviewedCuts","Missing end"))?;
        if start<Tick::ZERO || end<=start {return Err(bad("transcript.applyReviewedCuts","Invalid range"));}
        ranges.push(TimeRange::from_bounds(start,end));
    }
    ranges.sort_by_key(|r|r.start);
    let mut merged:Vec<TimeRange>=Vec::new();
    for r in ranges {
        if let Some(last)=merged.last_mut().filter(|last|last.end()>=r.start) {
            *last=TimeRange::from_bounds(last.start,last.end().max(r.end()));
        } else {merged.push(r)}
    }
    remove_ranges(s,"Remove Reviewed Transcript Matches",merged)
}

fn remove_pauses(s: &mut Session, p: &Value) -> Result<Value> {
    let words = sequence_words(s);
    let min = Tick::from_seconds_f64(f64_p(p, "minSeconds").unwrap_or(1.0));
    let keep = Tick::from_seconds_f64(f64_p(p, "keepSeconds").unwrap_or(0.15));
    let ranges = tx::find_pauses(&words, min, keep, s.sequence_rate());
    remove_ranges(s, "Remove Pauses", ranges)
}

fn remove_fillers(s: &mut Session, p: &Value) -> Result<Value> {
    let words = sequence_words(s);
    let fillers: Vec<String> = match p.get("fillers").and_then(Value::as_array) {
        Some(a) => a.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        None => tx::DEFAULT_FILLERS.iter().map(|f| f.to_string()).collect(),
    };
    let hits = tx::find_fillers(&words, &fillers);
    let ranges = tx::filler_ranges(&words, &hits, s.sequence_rate());
    remove_ranges(s, "Remove Filler Words", ranges)
}

/// Use selected project recordings, otherwise the active sequence's audio media.
pub fn take_groups(s:&Session)->Vec<Vec<tx::TakeSentence>> {
    let sources=targets(s,&json!({})).into_iter()
        .filter_map(|item|s.project.transcripts.get(&item).map(|t|(item,t.clone())))
        .collect::<Vec<_>>();
    tx::group_takes(&sources)
}
fn assemble_takes(s:&mut Session,p:&Value)->Result<Value> {
    let cmd="transcript.assembleTakes";
    if u64_p(p,"revision")!=Some(s.revision) {return Err(bad(cmd,"Project changed; refresh take comparison"));}
    let groups=take_groups(s);
    let review_all=bool_p(p,"reviewAll").unwrap_or(false);
    if review_all && !groups.iter().any(|group| group.len() > 1) {
        return Err(bad(cmd, "No matching retakes found. Single takes are available in the rough cut."));
    }
    let selected=p.get("choices").and_then(Value::as_array).ok_or_else(||bad(cmd,"Choose takes first"))?;
    if selected.len()!=groups.len() || selected.is_empty() {return Err(bad(cmd,"Take list changed; refresh comparison"));}
    let mut chosen=Vec::new();
    for (g,choice) in groups.iter().zip(selected) {
        if choice.is_null() || (review_all && g.len() < 2) { continue; }
        let i=choice.as_u64().and_then(|n|usize::try_from(n).ok()).ok_or_else(||bad(cmd,"Invalid take index"))?;
        let take=g.get(i).ok_or_else(||bad(cmd,"Invalid take index"))?;
        chosen.push(if review_all {g.clone()} else {vec![take.clone()]});
    }
    if chosen.is_empty(){
        return Err(bad(cmd, if review_all {"No matching retake groups selected"} else {"No takes selected"}));
    }
    let settings=s.active_sequence().ok_or(EngineError::NoSequence)?.settings.clone();
    let rate=settings.frame_rate;
    let label=if review_all {"Build Take Comparison"} else {"Assemble Smart Takes"};
    let title=if review_all {"Smart Takes — Comparison"} else {"Smart Takes — Rough Cut"};
    s.edit_group(label,|s|{
        let id=s.edit("Create Smart Takes Sequence",|pr,st|{
            let id=pr.new_sequence(title,settings,1,1,None);
            st.active_sequence=Some(id);
            if !st.open_sequences.contains(&id){st.open_sequences.push(id);}
            Ok(id)
        })?;
        let mut at=Tick::ZERO;
        let mut placed=0;
        for (index,group) in chosen.iter().enumerate() {
            if review_all && index>0 {at+=rate.snap_nearest(Tick::from_seconds_f64(5.0));}
            for take in group {
                let (video,audio)=s.project.source_streams(take.item);
                let mut start=rate.snap(take.start);
                if start>take.start {start-=rate.frame_duration();}
                let start=start.max(Tick::ZERO);
                let mut end=rate.snap(take.end);
                if end<take.end {end+=rate.frame_duration();}
                let dur=(end-start).max(rate.frame_duration());
                let mut args=json!({"item":take.item.0,"video":video,"audio":audio,"sourceIn":start.0,"duration":dur.0,"time":at.0,"insert":false});
                if video {args["track"]=json!("V1");}
                if audio {args["audioTrack"]=json!("A1");}
                let result=s.execute("timeline.place",args)?;
                let right=result["clips"].as_array().into_iter().flatten().filter_map(Value::as_u64)
                    .filter_map(|id|s.active_sequence()?.find_item(ClipId(id)).map(|(_,it)|it.end())).max();
                at=right.ok_or_else(||bad(cmd,"A take could not be placed from its original recording"))?;
                placed+=1;
            }
        }
        s.set_playhead(Tick::ZERO);
        s.events.push(crate::Event::OpenSequence(id));
        Ok(json!({"sequence":id.0,"takes":placed,"groups":chosen.len()}))
    })
}

fn create_captions(s: &mut Session, p: &Value) -> Result<Value> {
    let words = sequence_words(s);
    let d = CaptionRules::default();
    let rules = CaptionRules {
        max_chars: u64_p(p, "maxChars").map(|n| n as usize).unwrap_or(d.max_chars),
        lines: u64_p(p, "lines").map(|n| n as usize).unwrap_or(d.lines),
        min_duration: f64_p(p, "minSeconds").map(Tick::from_seconds_f64).unwrap_or(d.min_duration),
        max_duration: f64_p(p, "maxSeconds").map(Tick::from_seconds_f64).unwrap_or(d.max_duration),
        gap_frames: p.get("gapFrames").and_then(Value::as_i64).unwrap_or(d.gap_frames),
        break_pause: d.break_pause,
    };
    let blocks = tx::caption_blocks_limited(&words,&rules,s.sequence_rate(),u64_p(p,"maxWords").unwrap_or(u64::MAX).min(usize::MAX as u64) as usize);
    let target = p
        .get("replaceTrack")
        .map(|id| id.as_u64().map(TrackId).ok_or_else(|| bad("transcript.createCaptions", "replaceTrack must be a caption track id")))
        .transpose()?;
    let n = blocks.len();
    if n == 0 {
        return Err(bad("transcript.createCaptions", "the active sequence has no usable transcribed words"));
    }
    let style = p.get("newStyle").map(|value| {
        let mut style = serde_json::from_value::<filmcraft_project::CaptionStyle>(value.clone())
            .map_err(|e| bad("transcript.createCaptions", e.to_string()))?;
        if style.font.len() > 256 || style.font_style.len() > 128 {
            return Err(bad("transcript.createCaptions", "invalid caption font"));
        }
        if value.get("background").is_none() { style.background = false; }
        style.size = style.size.clamp(4.0, 256.0);
        style.margin = style.margin.clamp(0.0, 0.45);
        style.line_spacing = style.line_spacing.clamp(0.8, 4.0);
        style.outline = style.outline.clamp(0.0, 40.0);
        Ok(style)
    }).transpose()?;
    let format = str_p(p, "format").and_then(CaptionFormat::from_name).unwrap_or_default();
    let name = str_p(p, "name").unwrap_or("Transcript").to_string();
    let label = if target.is_some() { "Regenerate Captions" } else { "Create Captions" };
    let tid = s.edit_sequence(label, |q, ctx, st| {
        if let Some(tid) = target {
            let track = q.caption_track_mut(tid).ok_or_else(|| bad("transcript.createCaptions", "no such caption track in this sequence"))?;
            if track.locked {
                return Err(bad("transcript.createCaptions", "unlock the target caption track before regenerating"));
            }
            // Keep the target track and style intact; only regenerate timed cues from the transcript.
            track.captions = tx::blocks_to_captions(&blocks, ctx);
            st.caption_selection.clear();
            return Ok(tid);
        }
        let tid = TrackId(ctx.alloc());
        let mut t = CaptionTrack::new(tid, name, format);
        t.style = style.unwrap_or_else(|| filmcraft_project::CaptionStyle { background: false, ..Default::default() });
        t.captions = tx::blocks_to_captions(&blocks, ctx);
        q.caption_tracks.insert(0, t);
        st.caption_selection.clear();
        Ok(tid)
    })?;
    Ok(json!({"track": tid.0, "captions": n, "replaced": target.is_some()}))
}

/// A deliberately conservative rough-cut pipeline. Every successful action is grouped
/// into one undo entry, and an error rolls the entire project edit back.
fn smart_edit_background(s: &mut Session, p: &Value) -> Result<Value> {
    let mut params = if p.is_object() { p.clone() } else { json!({}) };
    params["transcribe"] = json!(false);
    crate::loudness_jobs::submit(s, params, crate::loudness_jobs::Operation::SmartEdit { transcripts: vec![] }, None)
}

fn smart_edit(s: &mut Session, p: &Value) -> Result<Value> {
    let transcribe = bool_p(p, "transcribe").unwrap_or(true);
    let pauses = bool_p(p, "pauses").unwrap_or(true);
    let fillers = bool_p(p, "fillers").unwrap_or(false);
    let captions = bool_p(p, "captions").unwrap_or(true);
    let voice = bool_p(p, "voice").unwrap_or(false);
    let loudness = bool_p(p, "loudness").unwrap_or(false);
    if ![transcribe, pauses, fillers, captions, voice, loudness].into_iter().any(|v| v) {
        return Err(bad("transcript.smartEdit", "choose at least one action"));
    }
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let ids: Vec<u64> = seq.audio_tracks.iter().flat_map(|t| &t.items).filter(|it| it.enabled)
        .filter_map(|it| media_item(s, it.item)).collect::<BTreeSet<_>>().into_iter()
        .filter(|id| !s.project.transcripts.contains_key(id)).map(|id| id.0).collect();
    let selected_audio: Vec<u64> = crate::essential_sound::targets(s, &json!({}))
        .into_iter().map(|id| id.0).collect();
    if (voice || loudness) && selected_audio.is_empty() {
        return Err(bad("transcript.smartEdit", "select the dialogue clips before enabling audio enhancement"));
    }
    let minimum = f64_p(p, "minSeconds").unwrap_or(0.8).clamp(0.2, 10.0);
    let padding = f64_p(p, "keepSeconds").unwrap_or(0.15).clamp(0.0, 0.5);
    s.edit_group("Smart Edit", |s| {
        let mut report = serde_json::Map::new();
        if transcribe && !ids.is_empty() {
            let mut params = json!({"items": ids, "language": "en", "diarize": false});
            if let Some(model) = str_p(p, "model") {
                params["model"] = json!(model);
            }
            report.insert("transcription".into(), generate(s, &params)?);
        }
        if (pauses || fillers || captions) && sequence_words(s).is_empty() {
            return Err(bad("transcript.smartEdit", "no transcript; enable English transcription or import one first"));
        }
        // Enhance before cutting so split clips inherit their original dialogue effects.
        // Only explicitly selected dialogue audio is processed; never touch all music tracks.
        if voice {
            report.insert("voice".into(), s.execute("essentialSound.applyPreset",
                json!({"clips": selected_audio, "type": "dialogue", "preset": "Balanced Voice"}))?);
        }
        if loudness {
            if !voice {
                s.execute("essentialSound.setType", json!({"clips": selected_audio, "type": "dialogue"}))?;
            }
            report.insert("loudness".into(), s.execute("essentialSound.autoMatch",
                json!({"clips": selected_audio}))?);
        }
        if fillers {
            report.insert("fillers".into(), remove_fillers(s, &json!({}))?);
        }
        if pauses {
            report.insert("pauses".into(), remove_pauses(s, &json!({"minSeconds": minimum, "keepSeconds": padding}))?);
        }
        if captions {
            // Never overwrite or double up an existing caption track.
            if s.active_sequence().is_some_and(|q| q.caption_tracks.iter().any(|t| !t.captions.is_empty())) {
                report.insert("captions".into(), json!({"skipped": "existing captions preserved"}));
            } else {
                report.insert("captions".into(), create_captions(s, &json!({"name":"Smart Edit"}))?);
            }
        }
        Ok(Value::Object(report))
    })
}

fn models(_: &mut Session, _: &Value) -> Result<Value> {
    let dir = models_dir();
    Ok(json!({
        "available": filmcraft_speech::available(),
        "default": filmcraft_speech::models::DEFAULT_MODEL,
        "dir": dir.as_ref().map(|d| d.to_string_lossy().to_string()),
        "models": filmcraft_speech::models::catalogue().iter().map(|m| json!({
            "id": m.id, "name": m.name, "multilingual": m.multilingual, "description": m.description,
            "license": m.license, "source": m.source, "size": m.size(),
            "installed": dir.as_ref().is_some_and(|d| filmcraft_speech::models::installed(d, m)),
        })).collect::<Vec<_>>(),
    }))
}

/// Download a catalogue model into `<data dir>/models` (feature `speech-download`). Hosts show
/// the size, source and licence (`transcript.models`) and ask before running this.
fn download_model(_: &mut Session, p: &Value) -> Result<Value> {
    let id = str_p(p, "model").unwrap_or(filmcraft_speech::models::DEFAULT_MODEL);
    let m = filmcraft_speech::models::find(id).ok_or_else(|| speech_err(SpeechError::UnknownModel(id.into())))?;
    let dir = models_dir().ok_or_else(|| EngineError::Other("no data directory for speech models".into()))?;
    #[cfg(feature = "speech-download")]
    {
        filmcraft_speech::models::download(&dir, m, &mut |_, _, _| true).map_err(speech_err)?;
        Ok(json!({"model": m.id, "dir": filmcraft_speech::models::model_dir(&dir, m).to_string_lossy()}))
    }
    #[cfg(not(feature = "speech-download"))]
    {
        let _ = (m, dir);
        Err(EngineError::Other("model downloads are not available in this build (built without the `speech-download` feature)".into()))
    }
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        spec(
            "transcript.generate",
            "Transcribe…",
            &["Sequence", "Transcript"],
            r#"{"items":[id]?,"model":"whisper-base"?,"language":"en|auto"?,"diarize":bool?,"maxSpeakers":n?}"#,
            can_transcribe,
            generate,
            true,
        ),
        spec(
            "transcript.set",
            "Import Transcript",
            &[],
            r#"{"item":id,"transcript":{"language":str,"speakers":[{"name":str}],"words":[{"text":str,"start":tick,"end":tick,"speaker":n?}]}}"#,
            always,
            set,
            true,
        ),
        spec("transcript.analyzeSilence","Analyze Silence", &[], r#"{"threshold":f?,"autoThreshold":bool?,"minSeconds":f?,"keepSeconds":f?}"#,has_seq,analyze_silence,false),
        spec("transcript.applySilence","Apply Reviewed Silence Cuts", &[],r#"{"indices":[n]}"#,has_seq,apply_silence,true),
        spec("transcript.assembleTakes", "Assemble Smart Takes", &[], r#"{"revision":n,"choices":[n|null],"reviewAll":bool?}"#, has_seq, assemble_takes, true),
        spec("transcript.applyReviewedCuts", "Apply Reviewed Transcript Cuts", &[], r#"{"revision":n,"sequence":id,"ranges":[{"start":tick,"end":tick}]}"#, has_transcript, apply_reviewed_cuts, true),
        spec("transcript.smartEdit", "Smart Edit", &["Sequence", "Transcript"],
            r#"{"transcribe":bool?,"pauses":bool?,"fillers":bool?,"captions":bool?,"voice":bool?,"loudness":bool?,"minSeconds":f?,"keepSeconds":f?,"model":str?}"#,
            has_seq, smart_edit, true),
        spec("transcript.smartEditBackground", "Apply Smart Edit in Background", &[],
            r#"{"pauses":bool?,"fillers":bool?,"captions":bool?,"voice":bool?,"loudness":bool?,"minSeconds":f?,"keepSeconds":f?}"#,
            has_seq, smart_edit_background, false),
        spec("transcript.delete", "Delete Transcript", &["Sequence", "Transcript"], r#"{"items":[id]?}"#, has_transcripts, delete, true),
        spec("transcript.inspect", "Inspect Transcript", &[], r#"{"paragraphGapSeconds":f?}"#, always, inspect, false),
        spec("transcript.search", "Search Transcript", &[], r#"{"query":str}"#, always, search, false),
        spec("transcript.editWord", "Correct or Insert Transcript Words", &[], r#"{"revision":n,"index":n,"text":str,"mode":"replace|before|after","startSeconds":f64?,"endSeconds":f64?}"#, has_transcript, edit_word, true),
        spec("transcript.generateBackground", "Transcribe in Background", &[], r#"{"items":[id]?,"item":id?,"sequence":bool?,"onlyMissing":bool?,"model":str?,"threads":n?,"language":str?,"diarize":bool?,"maxSpeakers":n?,"lowMemory":bool?,"smartEdit":object?}"#, can_transcribe, generate_background, false),
        spec("transcript.downloadBackground", "Download Speech Model in Background", &[], r#"{"model":str?}"#, can_download, download_background, false),
        spec("transcript.models", "List Speech Models", &[], "{}", always, models, false),
        spec("transcript.downloadModel", "Download Speech Model", &[], r#"{"model":"whisper-base"?}"#, can_download, download_model, true),
        spec("transcript.select", "Mark Selected Text", &[], r#"{"from":word,"to":word?}"#, has_transcript, select, true),
        spec("transcript.extract", "Extract Selected Text", &[], r#"{"from":word,"to":word?}"#, has_transcript, |s, p| extract_or_lift(s, p, true), true),
        spec("transcript.lift", "Lift Selected Text", &[], r#"{"from":word,"to":word?}"#, has_transcript, |s, p| extract_or_lift(s, p, false), true),
        spec(
            "transcript.renameSpeaker",
            "Rename Speaker…",
            &[],
            r#"{"speaker":"Speaker 1"|index,"name":str,"item":id?}"#,
            has_transcripts,
            rename_speaker,
            true,
        ),
        spec(
            "transcript.removePauses",
            "Remove Pauses",
            &["Sequence", "Transcript"],
            r#"{"minSeconds":f?,"keepSeconds":f?}"#,
            has_transcript,
            remove_pauses,
            true,
        ),
        spec("transcript.removeFillers", "Remove Filler Words", &["Sequence", "Transcript"], r#"{"fillers":[str]?}"#, has_transcript, remove_fillers, true),
        spec(
            "transcript.createCaptions",
            "Create Captions from Transcript…",
            &["Sequence", "Transcript"],
            r#"{"maxChars":n?,"maxWords":n?,"lines":1|2?,"minSeconds":f?,"maxSeconds":f?,"gapFrames":n?,"format":str?,"name":str?,"replaceTrack":id?}"#,
            has_transcript,
            create_captions,
            true,
        ),
    ]
}
