use std::sync::mpsc::channel;

use crate::support::{Drive, build, builder, demo_session, driver, painted_texts, start};
use filmcraft_ui_egui::FilmcraftApp;
use serde_json::json;

driver!(Driver);

fn launch(session: filmcraft_engine::Session) -> Driver {
    let (tx,rx)=channel();
    let harness=build(builder(),FilmcraftApp::new(session).with_control(rx));
    start(Driver{harness,tx})
}

#[test]
fn smart_edit_button_starts_cached_dialogue_analysis_without_an_invalid_parameter_error() {
    let mut session=demo_session();
    let ids:Vec<_>=session.active_sequence().unwrap().audio_tracks.iter().flat_map(|tr| &tr.items)
        .map(|clip| (clip.item,clip.source_in)).collect();
    for (item,start) in ids {
        let from=start.0+filmcraft_time::Tick::from_seconds_f64(0.2).0;
        let end=start.0+filmcraft_time::Tick::from_seconds_f64(0.6).0;
        session.execute("transcript.set",json!({"item":item.0,"transcript":{"language":"en","words":[{"text":"Hello.","start":from,"end":end}]}})).unwrap();
    }
    let mut d=launch(session);
    d.ok("ui.set",json!({"workspace":"Captions and Graphics"}));
    d.ok("ui.click",json!({"id":"text.tab.Smart Edit"}));
    d.frames(3);
    d.ok("ui.click",json!({"id":"text.smartEdit.apply"}));
    d.frames(3);
    let jobs=d.ok("engine.execute",json!({"command":"jobs.list","params":{}}));
    assert!(jobs.as_array().unwrap().iter().any(|job|job["label"]=="Smart Edit"),
        "jobs: {jobs}; visible text: {:?}", painted_texts(&d.harness).iter().map(|s|s.galley.text()).collect::<Vec<_>>());
    assert!(!painted_texts(&d.harness).iter().any(|s|s.galley.text().contains("invalid parameters")));
}

#[test]
fn fast_auto_cut_click_shows_review_without_recognizer() {
    let dir=tempfile::tempdir().unwrap();
    let path=dir.path().join("quiet-middle.wav");
    let a:Vec<f32>=(0..144_000).map(|i| if (48_000..96_000).contains(&i) {0.0} else {0.25*(i as f32*0.07).sin()}).collect();
    let payload=(a.len()*2) as u32;
    let mut wav=Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36+payload).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&48_000u32.to_le_bytes());
    wav.extend_from_slice(&96_000u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&payload.to_le_bytes());
    for sample in a { wav.extend_from_slice(&((sample*32_767.0) as i16).to_le_bytes()); }
    std::fs::write(&path,wav).unwrap();
    let mut session=filmcraft_engine::Session::default();
    session.execute("file.newSequence",json!({"name":"Review", "fps":24,"video":1,"audio":1})).unwrap();
    let item=session.execute("file.import",json!({"paths":[path]})).unwrap()["items"][0].as_u64().unwrap();
    session.execute("timeline.place",json!({"item":item,"track":"A1","frame":0})).unwrap();
    let mut d=launch(session);
    d.ok("ui.set",json!({"workspace":"Captions and Graphics"}));
    d.ok("ui.click",json!({"id":"text.tab.Smart Edit"}));
    d.ok("ui.click",json!({"id":"text.fastAutoCut.open"}));
    d.frames(3);
    d.ok("ui.click",json!({"id":"text.fastAutoCut.analyze"}));
    let deadline=std::time::Instant::now()+std::time::Duration::from_secs(4);
    while std::time::Instant::now()<deadline {
        d.frames(3);
        if painted_texts(&d.harness).iter().any(|s|s.galley.text().contains("1 proposed cuts")) {return;}
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("Fast Auto Cut did not offer the known silent interval: {:?}",painted_texts(&d.harness).iter().map(|s|s.galley.text()).collect::<Vec<_>>());
}
