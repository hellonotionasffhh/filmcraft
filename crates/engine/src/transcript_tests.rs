use std::sync::Arc;

use serde_json::json;

use crate::Session;
use filmcraft_project::{ItemId, Transcript, Word};
use filmcraft_speech::FixedTranscriber;
use filmcraft_time::Tick;

/// The demo project with a fake transcriber whose transcript fits the first A1 clip's media:
/// "Hello um world." (Speaker 1), a 1.2 s pause, "Second speaker here." (Speaker 2).
fn session() -> (Session, ItemId, Tick) {
    let mut s = Session::default();
    s.execute("file.openDemoProject", json!({})).unwrap();
    let q = s.active_sequence().unwrap();
    let a = &q.audio_tracks[0].items[0];
    let (item, sin) = (a.item, a.source_in);
    let sec = |x: f64| sin + Tick::from_seconds_f64(x);
    let mut t = Transcript { language: "en".into(), ..Default::default() };
    for (text, a, b, sp) in
        [("Hello", 0.2, 0.5, 0), ("um", 0.6, 0.9, 0), ("world.", 1.0, 1.4, 0), ("Second", 2.6, 3.0, 1), ("speaker", 3.0, 3.5, 1), ("here.", 3.5, 4.0, 1)]
    {
        let mut w = Word::new(text, sec(a), sec(b));
        w.speaker = Some(sp);
        t.words.push(w);
    }
    t.normalize();
    s.transcriber = Some(Arc::new(FixedTranscriber { transcript: t, id: "fixed".into() }));
    let start = a_start(&s);
    (s, item, start)
}

fn a_start(s: &Session) -> Tick {
    s.active_sequence().unwrap().audio_tracks[0].items[0].start
}

fn words(s: &mut Session) -> Vec<String> {
    let r = s.execute("transcript.inspect", json!({})).unwrap();
    r["words"].as_array().unwrap().iter().map(|w| w["text"].as_str().unwrap().to_string()).collect()
}

#[test]
fn generate_inspect_search_and_rename() {
    let (mut s, item, start) = session();
    assert!(s.execute("transcript.select", json!({"from": 0})).is_err(), "disabled before transcribing");
    let r = s.execute("transcript.generate", json!({"items": [item.0]})).unwrap();
    assert_eq!(r["items"][0]["words"], 6, "{r}");
    assert_eq!(r["items"][0]["source"], "fixed");
    assert_eq!(s.project.transcripts[&item].words.len(), 6);

    let r = s.execute("transcript.inspect", json!({})).unwrap();
    assert_eq!(words(&mut s), ["Hello", "um", "world.", "Second", "speaker", "here."]);
    assert_eq!(r["words"][0]["start"].as_i64().unwrap(), (start + Tick::from_seconds_f64(0.2)).0, "mapped to sequence time");
    assert_eq!(r["paragraphs"].as_array().unwrap().len(), 2, "speaker change splits paragraphs: {}", r["paragraphs"]);
    assert_eq!(r["speakers"], json!(["Speaker 1", "Speaker 2"]));

    let r = s.execute("transcript.search", json!({"query": "second spea"})).unwrap();
    assert_eq!(r["matches"], json!([{"from": 3, "to": 4, "start": r["matches"][0]["start"], "end": r["matches"][0]["end"]}]));

    s.execute("transcript.renameSpeaker", json!({"speaker": "Speaker 2", "name": "Ann"})).unwrap();
    let r = s.execute("transcript.inspect", json!({})).unwrap();
    assert_eq!(r["words"][3]["speaker"], "Ann");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.project.transcripts[&item].speakers[1].name, "Speaker 2");
    s.execute("transcript.renameSpeaker", json!({"speaker": 0, "item": item.0, "name": "Bo"})).unwrap();
    assert_eq!(s.project.transcripts[&item].speakers[0].name, "Bo");
    assert!(s.execute("transcript.renameSpeaker", json!({"speaker": "Nobody", "name": "X"})).is_err());

    // transcribing is one undo step
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert!(s.project.transcripts.is_empty());
}

#[test]
fn select_extract_and_lift_by_words() {
    let (mut s, item, _) = session();
    s.execute("transcript.generate", json!({"items": [item.0]})).unwrap();
    let rate = s.sequence_rate();
    let before = s.active_sequence().unwrap().duration();

    let r = s.execute("transcript.select", json!({"from": 3, "to": 5})).unwrap();
    let (a, b) = (Tick(r["start"].as_i64().unwrap()), Tick(r["end"].as_i64().unwrap()));
    let q = s.active_sequence().unwrap();
    assert_eq!(q.mark_in, Some(a));
    assert_eq!(q.mark_out, Some(b - rate.frame_duration()), "Out is the last frame inside");
    assert_eq!(rate.snap(a), a, "frame aligned");
    assert_eq!(s.playhead(), a);

    // Extract "um": the sequence gets shorter by the word's frames and the word is gone
    let r = s.execute("transcript.extract", json!({"from": 1})).unwrap();
    let cut = Tick(r["end"].as_i64().unwrap()) - Tick(r["start"].as_i64().unwrap());
    assert!(cut > Tick::ZERO);
    assert_eq!(s.active_sequence().unwrap().duration(), before - cut);
    assert!(!words(&mut s).contains(&"um".to_string()), "{:?}", words(&mut s));
    s.active_sequence().unwrap().check().unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap().duration(), before);

    // Lift leaves a gap: same duration, word gone
    s.execute("transcript.lift", json!({"from": 1, "to": 1})).unwrap();
    assert_eq!(s.active_sequence().unwrap().duration(), before);
    assert_eq!(words(&mut s), ["Hello", "world.", "Second", "speaker", "here."]);
    assert!(s.execute("transcript.extract", json!({"from": 99})).is_err());
}

#[test]
fn remove_fillers_pauses_and_create_captions() {
    let (mut s, item, _) = session();
    s.execute("transcript.generate", json!({"items": [item.0]})).unwrap();
    let before = s.active_sequence().unwrap().duration();
    let r = s.execute("transcript.removeFillers", json!({})).unwrap();
    assert_eq!(r["removed"], 1, "{r}");
    assert!(!words(&mut s).contains(&"um".to_string()));
    let r = s.execute("transcript.removePauses", json!({"minSeconds": 1.0, "keepSeconds": 0.1})).unwrap();
    assert_eq!(r["removed"], 1, "{r}");
    let after = s.active_sequence().unwrap().duration();
    assert!(after < before - Tick::from_seconds_f64(1.0), "the pause and the filler are gone");
    assert_eq!(words(&mut s).len(), 5);
    s.active_sequence().unwrap().check().unwrap();

    let r = s.execute("transcript.createCaptions", json!({"maxChars": 32})).unwrap();
    assert_eq!(r["captions"], 2, "one caption per speaker: {r}");
    let q = s.active_sequence().unwrap();
    let tr = &q.caption_tracks[0];
    assert_eq!(tr.captions[0].text, "Hello world.");
    assert_eq!(tr.captions[1].speaker.as_deref(), Some("Speaker 2"));
    q.check().unwrap();
}

#[test]
fn regenerate_captions_from_saved_words_preserves_track_style_and_is_undoable() {
    let (mut s, item, _) = session();
    s.transcriber = None;
    let start = s.active_sequence().unwrap().audio_tracks[0].items[0].source_in;
    let time = |seconds| (start + Tick::from_seconds_f64(seconds)).0;
    let words: Vec<_> = [
        ("Hello", 0.2, 0.5, 0), ("um", 0.6, 0.9, 0), ("world.", 1.0, 1.4, 0),
        ("Second", 2.6, 3.0, 1), ("speaker", 3.0, 3.5, 1), ("here.", 3.5, 4.0, 1),
    ]
        .into_iter()
        .map(|(text, a, b, speaker)| json!({"text":text,"start":time(a),"end":time(b),"speaker":speaker}))
        .collect();
    s.execute("transcript.set", json!({"item": item.0, "transcript": {"language":"en","words":words}})).unwrap();
    let first = s.execute("transcript.createCaptions", json!({"maxChars": 42})).unwrap();
    assert_eq!(first["captions"], 2);
    let tid = filmcraft_project::TrackId(first["track"].as_u64().unwrap());
    s.execute("captions.setStyle", json!({"track": tid.0, "size": 44, "color": "#ffcc00"})).unwrap();
    let previous = s.active_sequence().unwrap().caption_track(tid).unwrap().clone();
    let transcript_before = s.project.transcripts.get(&item).unwrap().clone();
    let updated = s.execute("transcript.createCaptions", json!({"replaceTrack": tid.0, "maxWords": 1})).unwrap();
    assert_eq!(updated, json!({"track":tid.0,"captions":6,"replaced":true}));
    let q = s.active_sequence().unwrap();
    assert_eq!(q.caption_tracks.len(), 1);
    let actual = q.caption_track(tid).unwrap();
    assert_eq!(actual.style, previous.style);
    assert_eq!(actual.name, previous.name);
    assert_eq!(actual.format, previous.format);
    assert_eq!(actual.captions.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(), ["Hello", "um", "world.", "Second", "speaker", "here."]);
    assert_eq!(*s.project.transcripts.get(&item).unwrap(), transcript_before);
    q.check().unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap().caption_track(tid).unwrap().captions, previous.captions);
    s.execute("edit.redo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap().caption_track(tid).unwrap().captions.len(), 6);

    s.execute("captions.setTrack", json!({"track": tid.0, "locked": true})).unwrap();
    let locked = s.active_sequence().unwrap().caption_track(tid).unwrap().clone();
    for invalid in [json!(tid.0), json!(999_999_u64), json!("C1"), serde_json::Value::Null] {
        assert!(s.execute("transcript.createCaptions", json!({"replaceTrack": invalid})).is_err());
        assert_eq!(s.active_sequence().unwrap().caption_track(tid).unwrap().captions, locked.captions);
    }
}

#[test]
fn set_delete_and_models() {
    let (mut s, item, _) = session();
    let t = json!({"language": "en", "words": [
        {"text": "b", "start": 2000, "end": 3000, "speaker": 1},
        {"text": "a", "start": 0, "end": 1000},
    ]});
    let r = s.execute("transcript.set", json!({"item": item.0, "transcript": t})).unwrap();
    assert_eq!(r["words"], 2);
    let tr = &s.project.transcripts[&item];
    assert_eq!(tr.words[0].text, "a", "normalized: sorted");
    assert_eq!(tr.speakers.len(), 2, "missing speaker labels added");
    assert_eq!(tr.source, "imported");
    assert!(s.execute("transcript.set", json!({"item": 999_999, "transcript": {}})).is_err());
    assert!(s.execute("transcript.set", json!({"item": item.0, "transcript": {"words": 3}})).is_err());

    // survives save/load
    let bytes = filmcraft_format::encode(&s.project, true);
    let back = filmcraft_format::decode(&bytes).unwrap();
    assert_eq!(back.project.transcripts[&item].words.len(), 2);

    s.execute("transcript.delete", json!({"items": [item.0]})).unwrap();
    assert!(s.project.transcripts.is_empty());
    assert!(s.execute("transcript.delete", json!({})).is_err());

    let m = s.execute("transcript.models", json!({})).unwrap();
    assert_eq!(m["available"], filmcraft_speech::available());
    assert!(m["models"].as_array().unwrap().iter().any(|x| x["id"] == "whisper-base"));
}

#[test]
fn generate_without_a_transcriber() {
    let (mut s, item, _) = session();
    s.transcriber = None;
    let e = s.execute("transcript.generate", json!({"items": [item.0], "model": "nope"})).unwrap_err().to_string();
    // a build without speech-to-text says that first: the command is disabled (#97)
    let why = if filmcraft_speech::available() { "unknown speech model" } else { "not available in this build" };
    assert!(e.contains(why), "{e}");
    if !filmcraft_speech::available() {
        assert!(!s.is_enabled("sequence.transcribe"), "Transcribe Sequence follows transcript.generate");
        let e = s.execute("transcript.generate", json!({"items": [item.0]})).unwrap_err().to_string();
        assert!(e.contains("whisper") && e.contains("not available"), "{e}");
        #[cfg(not(feature = "speech-download"))]
        assert!(s.execute("transcript.downloadModel", json!({})).unwrap_err().to_string().contains("not available"));
    }
    // defaults to the media of the open sequence's audio clips
    s.transcriber = Some(Arc::new(FixedTranscriber { transcript: Transcript::default(), id: "empty".into() }));
    assert!(s.is_enabled("sequence.transcribe"), "an installed recogniser enables Transcribe Sequence");
    let r = s.execute("transcript.generate", json!({})).unwrap();
    assert!(r["items"].as_array().unwrap().len() >= 2, "{r}");
}

#[test]
fn smart_edit_groups_rough_cut_and_preserves_caption_track() {
    let (mut s, item, _) = session();
    s.execute("transcript.generate", json!({"items": [item.0]})).unwrap();
    let before = s.active_sequence().unwrap().duration();
    let result = s.execute("transcript.smartEdit", json!({"transcribe":false, "fillers":true,
        "pauses":true, "minSeconds":1.0, "keepSeconds":0.1, "captions":true})).unwrap();
    assert_eq!(result["fillers"]["removed"], 1);
    assert_eq!(result["pauses"]["removed"], 1);
    assert_eq!(result["captions"]["captions"], 2);
    assert!(s.active_sequence().unwrap().duration() < before);
    s.active_sequence().unwrap().check().unwrap();
    let count = s.active_sequence().unwrap().caption_tracks.len();
    let repeated = s.execute("transcript.smartEdit", json!({"transcribe":false,
        "pauses":false,"fillers":false,"captions":true})).unwrap();
    assert!(repeated["captions"]["skipped"].is_string());
    assert_eq!(s.active_sequence().unwrap().caption_tracks.len(), count);
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap().duration(), before);
    assert!(words(&mut s).contains(&"um".to_string()));
    s.execute("edit.redo", json!({})).unwrap();
    assert!(s.active_sequence().unwrap().duration() < before);
}

#[test]
fn smart_edit_without_transcript_refuses_instead_of_cutting() {
    let (mut s, _, _) = session();
    let before = s.active_sequence().unwrap().duration();
    assert!(s.execute("transcript.smartEdit", json!({"transcribe":false,"pauses":true})).is_err());
    assert_eq!(s.active_sequence().unwrap().duration(), before);
}

#[test]
fn fast_auto_cut_reviews_silence_without_a_model_and_ripples_picture_and_sound() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("three-beats.wav");
    let sr = 48_000;
    let audio: Vec<_> = (0..sr * 3).map(|i| {
        if (sr..sr * 2).contains(&i) { 0.0 } else { 0.25 * (i as f32 * 0.07).sin() }
    }).collect();
    std::fs::write(&path, filmcraft_media::wav::write_wav16(&audio, 1, sr as u32)).unwrap();

    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name":"Fast Auto Cut QA","width":160,"height":90,"fps":24,"video":1,"audio":1})).unwrap();
    let a = s.execute("file.import", json!({"paths": [path]})).unwrap()["items"][0].as_u64().unwrap();
    let v = s.execute("file.newColorMatte", json!({"seconds":3})).unwrap()["item"].as_u64().unwrap();
    s.execute("timeline.place", json!({"item": v, "track": "V1", "frame": 0})).unwrap();
    s.execute("timeline.place", json!({"item": a, "track": "A1", "frame": 0})).unwrap();
    s.state.selection.clear();
    let before = s.project.clone();
    s.execute("transcript.analyzeSilence", json!({"threshold": -40, "minSeconds": 0.5, "keepSeconds": 0.1})).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
    while s.silence_review.is_none() && std::time::Instant::now() < deadline {
        crate::transcript::poll(&mut s);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let review = s.silence_review.as_ref().expect("review generated without a speech model");
    assert_eq!(review.ranges.len(), 1);
    let range = review.ranges[0];
    assert!(range.start > Tick::from_seconds_f64(1.0) && range.end() < Tick::from_seconds_f64(2.0));
    assert_eq!(s.project, before, "analyzing is non-destructive");

    let applied = s.execute("transcript.applySilence", json!({"indices": [0]})).unwrap();
    assert_eq!(applied["removed"], 1);
    let q = s.active_sequence().unwrap();
    let spans = |track: &filmcraft_project::Track| track.items.iter().map(|i| (i.start, i.duration)).collect::<Vec<_>>();
    assert_eq!(spans(&q.video_tracks[0]), spans(&q.audio_tracks[0]), "picture stays aligned with dialogue");
    assert!(q.duration() < Tick::from_seconds_f64(3.0));
    s.undo().unwrap();
    assert_eq!(s.project, before, "one undo restores the original cut and both tracks");
}

#[test]
fn smart_take_comparison_skips_singletons_and_places_matched_groups_five_seconds_apart() {
    let dir=tempfile::tempdir().unwrap();
    let mut s=Session::default();
    s.execute("file.newSequence",json!({"name":"Original", "fps":24,"video":1,"audio":1})).unwrap();
    let original=s.state.active_sequence.unwrap();
    let line=|text:&str,from:f64| text.split_whitespace().enumerate().map(move |(i,w)| {
        let t=from+i as f64*0.12;
        Word::new(w,Tick::from_seconds_f64(t),Tick::from_seconds_f64(t+0.1))
    }).collect::<Vec<_>>();
    let mut sources=Vec::new();
    for i in 0..2 {
        let path=dir.path().join(format!("take-{i}.wav"));
        std::fs::write(&path,filmcraft_media::wav::write_wav16(&vec![0.0; 48000*5],1,48000)).unwrap();
        let item=s.execute("file.import",json!({"paths":[path]})).unwrap()["items"][0].as_u64().unwrap();
        let mut words=line(if i == 0 {"Design the brand identity."} else {"Design the grand identity."},0.4+i as f64*0.2);
        if i == 0 { words.extend(line("Keep only in rough cut.", 1.1)); }
        words.extend(line("Choose a strong typeface.",2.0+i as f64*0.3));
        s.execute("transcript.set",json!({"item":item,"transcript":Transcript{language:"en".into(),words,..Default::default()}})).unwrap();
        sources.push(item);
    }
    s.execute("project.select",json!({"items":sources})).unwrap();
    let before=s.project.clone();
    let revision=s.revision;
    let all = crate::transcript::take_groups(&s);
    assert_eq!(all.iter().map(Vec::len).collect::<Vec<_>>(), [2, 1, 2]);
    let result=s.execute("transcript.assembleTakes",json!({"revision":revision,"choices":[0,0,0],"reviewAll":true})).unwrap();
    assert_eq!(result["groups"], 2);
    assert_eq!(result["takes"],4);
    let comparison=s.active_sequence().unwrap();
    let clips=&comparison.audio_tracks[0].items;
    assert_eq!(clips.len(),4);
    assert_eq!(clips[0].end(),clips[1].start);
    assert_eq!(clips[2].end(),clips[3].start);
    let rate = comparison.settings.frame_rate;
    assert_eq!(clips[0].start, Tick::ZERO);
    assert_eq!(clips[2].start-clips[1].end(),rate.snap_nearest(Tick::from_seconds_f64(5.0)));
    for clip in clips {
        assert_eq!(rate.snap(clip.start), clip.start);
        assert_eq!(rate.snap(clip.end()), clip.end());
    }
    assert_eq!(s.project.sequence(original),before.sequence(original));
    s.undo().unwrap();
    assert_eq!(s.project,before);

    // The same selection produces one take per sentence, including the singleton, in the rough cut.
    s.state.active_sequence = Some(original);
    s.execute("project.select", json!({"items":sources})).unwrap();
    let assembled = s.execute("transcript.assembleTakes", json!({"revision": s.revision, "choices":[1,0,0]})).unwrap();
    assert_eq!(assembled["takes"], 3);
    let rough_cut = s.active_sequence().unwrap();
    assert_eq!(rough_cut.audio_tracks[0].items.len(), 3);
    for pair in rough_cut.audio_tracks[0].items.windows(2) {
        assert_eq!(pair[0].end(), pair[1].start);
    }
}

#[test]
fn edit_transcript_words_leaves_source_timing_and_timeline_untouched() {
    let (mut s, item, _) = session();
    let start = s.active_sequence().unwrap().audio_tracks[0].items[0].source_in;
    let time = |sec| (start + Tick::from_seconds_f64(sec)).0;
    s.execute("transcript.set", json!({"item":item.0,"transcript":{"words":[
        {"text":"mist","start":time(0.2),"end":time(0.5)},
        {"text":"end","start":time(1.0),"end":time(1.3)}
    ]}})).unwrap();
    let original = s.active_sequence().unwrap().clone();
    let stale = s.revision;
    s.execute("transcript.editWord", json!({"revision": stale, "index":0,"text":"missed word"})).unwrap();
    assert!(s.execute("transcript.editWord",json!({"revision":stale,"index":0,"text":"stale"})).is_err());
    s.execute("transcript.editWord", json!({"revision":s.revision,"index":1,"text":"middle","mode":"after"})).unwrap();
    assert_eq!(*s.active_sequence().unwrap(), original);
    let transcript = &s.project.transcripts[&item];
    assert_eq!(transcript.text(), "missed word middle end");
    assert_eq!(transcript.words[0].start.0, time(0.2));
    assert_eq!(transcript.words[1].end.0, time(0.5));
    assert_eq!(transcript.words[3].start.0, time(1.0));
    assert_eq!(transcript.words[3].end.0, time(1.3));
    let current = s.revision;
    assert!(s.execute("transcript.editWord", json!({"revision":current,"index":0,"text":"no gap","mode":"after"})).is_err());
    let words = crate::transcript::sequence_words(&s);
    let at = words[3].start.0 as f64 / filmcraft_time::TICKS_PER_SECOND as f64;
    let until = words[3].end.0 as f64 / filmcraft_time::TICKS_PER_SECOND as f64;
    assert!(s.execute("transcript.editWord", json!({"revision":s.revision,"index":3,"text":"end","startSeconds":0.0,"endSeconds":until})).is_err());
    s.execute("transcript.editWord", json!({"revision":s.revision,"index":3,"text":"end","startSeconds":at+0.025,"endSeconds":until})).unwrap();
    assert_eq!(crate::transcript::sequence_words(&s)[3].start, Tick::from_seconds_f64(at+0.025));
    assert_eq!(*s.active_sequence().unwrap(), original);
    let created = s.execute("transcript.createCaptions", json!({})).unwrap();
    let track = s.active_sequence().unwrap().caption_track(filmcraft_project::TrackId(created["track"].as_u64().unwrap())).unwrap();
    assert!(!track.style.background, "new transcript tracks default to clean captions");
}
