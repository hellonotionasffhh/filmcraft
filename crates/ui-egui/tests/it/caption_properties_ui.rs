//! The Properties panel edits the selected caption (#1846): an imported SRT caption picked in the
//! timeline shows its text and in/out times there, and editing the text changes the caption.

use crate::support::{Drive, Launch, builder, demo_session, driver};
use serde_json::{Value, json};

driver!(Driver);

impl Driver {
    fn ids(&mut self, prefix: &str) -> Vec<String> {
        self.frames(2);
        let v = self.ok("ui.elements", json!({"prefix": prefix}));
        v.as_array().expect("elements").iter().filter_map(|e| e["id"].as_str().map(str::to_string)).collect()
    }
    fn captions(&mut self) -> Vec<Value> {
        let r = self.exec("captions.list", json!({}));
        r["tracks"][0]["captions"].as_array().expect("captions").clone()
    }
}

#[test]
fn properties_panel_edits_the_selected_caption() {
    let dir = std::env::temp_dir().join(format!("filmcraft-caption-props-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let srt = dir.join("two.srt");
    std::fs::write(&srt, "1\n00:00:01,000 --> 00:00:02,500\nFirst line\n\n2\n00:00:03,000 --> 00:00:04,000\nSecond line\n").expect("write srt");

    let mut d = Driver::open(demo_session(), builder());
    d.exec("captions.import", json!({"path": srt.to_string_lossy()}));
    let caps = d.captions();
    assert_eq!(caps.len(), 2, "{caps:?}");
    let first = caps[0]["id"].as_u64().expect("caption id");

    d.ok("ui.panel.show", json!({"panel": "Properties"}));
    d.ok("ui.click", json!({"id": format!("timeline.caption.{first}")}));
    d.frames(3);
    assert_eq!(d.harness.state().session.state.caption_selection.iter().map(|c| c.0).collect::<Vec<_>>(), vec![first]);
    let shown = d.ids("properties.caption.");
    for id in ["properties.caption.text", "properties.caption.in", "properties.caption.out"] {
        assert!(shown.iter().any(|s| s == id), "{id} missing from Properties: {shown:?}");
    }

    // the field holds the caption's text: typing at its end extends it
    d.ok("ui.click", json!({"id": "properties.caption.text"}));
    d.ok("ui.key", json!({"key": "End"}));
    d.ok("ui.type", json!({"text": " edited"}));
    d.ok("ui.key", json!({"key": "Escape"}));
    d.frames(3);
    let caps = d.captions();
    assert_eq!(caps[0]["text"], "First line edited", "{caps:?}");
    assert_eq!(caps[1]["text"], "Second line", "{caps:?}");
    let _ = std::fs::remove_dir_all(&dir);
}


#[test]
fn properties_styles_only_the_selected_cues_at_different_times() {
    let mut d = Driver::open(demo_session(), builder());
    let track = d.exec("captions.newTrack", json!({"name":"Titles"}))["track"].as_u64().unwrap();
    let mut ids = Vec::new();
    for (seconds, text) in [(0.0, "first"), (2.0, "second"), (4.0, "untouched")] {
        ids.push(d.exec("captions.add", json!({"track":track,"seconds":seconds,"durationSeconds":1.0,"text":text}))["caption"].as_u64().unwrap());
    }
    d.ok("ui.panel.show", json!({"panel": "Properties"}));
    d.exec("captions.select", json!({"captions":&ids[0..2]}));
    d.frames(3);
    for field in ["font", "fontStyle", "size", "fill", "background", "outline"] {
        assert!(d.has(&format!("properties.caption.style.{field}")), "{field} missing");
    }
    d.click("properties.caption.style.size");
    d.ok("ui.type", json!({"text":"76"}));
    d.ok("ui.key", json!({"key":"Enter"}));
    d.frames(3);
    let cues = d.captions();
    assert_eq!(cues[0]["styleOverrides"]["size"], 76.0);
    assert_eq!(cues[1]["styleOverrides"]["size"], 76.0);
    assert!(cues[2]["styleOverrides"].is_null());
    assert_eq!(cues[0]["text"], "first");
    assert_eq!(cues[1]["text"], "second");
    d.exec("edit.undo", json!({}));
    assert!(d.captions()[0]["styleOverrides"].is_null());
}

#[test]
fn shortcut_edits_the_cue_at_playhead_not_an_old_selection() {
    let mut d = Driver::open(demo_session(), builder());
    let track = d.exec("captions.newTrack", json!({"name":"Captions"}))["track"].as_u64().unwrap();
    let first = d.exec("captions.add", json!({"track":track,"seconds":0.0,"durationSeconds":1.0,"text":"old"}))["caption"].as_u64().unwrap();
    let target = d.exec("captions.add", json!({"track":track,"seconds":2.0,"durationSeconds":1.0,"text":"current"}))["caption"].as_u64().unwrap();
    d.exec("captions.select", json!({"captions":[first]}));
    d.exec("playhead.set", json!({"seconds":2.5}));
    let session = &d.harness.state().session;
    let parked = session.playhead();
    // Set Playhead rounds to a frame on the demo's 23.976 timeline, not the raw seconds tick.
    assert_eq!(parked, session.sequence_rate().snap(filmcraft_time::Tick::from_seconds_f64(2.5)));
    assert_eq!(session.state.caption_selection.as_slice(), &[filmcraft_project::ClipId(first)]);
    d.ok("ui.key", json!({"key":"Cmd+Alt+Shift+C"}));
    d.frames(3);
    assert_eq!(d.harness.state().session.state.caption_selection.as_slice(), &[filmcraft_project::ClipId(target)]);
    assert_eq!(d.harness.state().session.playhead(), parked, "the shortcut must not move the parked playhead");
    d.ok("ui.key", json!({"key":"End"}));
    d.ok("ui.type", json!({"text":" edited"}));
    d.ok("ui.key", json!({"key":"Escape"}));
    d.frames(3);
    let cues = d.captions();
    assert_eq!(cues[0]["text"], "old");
    assert_eq!(cues[1]["text"], "current edited");
}
