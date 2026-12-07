//! Native, opt-in stem separation. No audio is sent over the network. The sidecar
//! owns the neural runtime; no model or ORT allocations remain in the editor when it exits.
//! Decode, inference and WAV writing happen in a cancellable worker, in bounded chunks.
use std::io::{Read,Seek,SeekFrom,Write};
use std::path::{Path,PathBuf};
use std::sync::atomic::Ordering;
use serde_json::{Value,json};
use crate::{EngineError,Result,Session,Job};
use crate::commands::{CommandSpec,has_seq,bad};
use crate::transcript::{speech_job,speech_lock,finish_speech_job};

const SR:u32=44100;
const CHUNK:usize=90*SR as usize;
const CONTEXT:usize=SR as usize*2;
const FADE:usize=SR as usize/4;

pub struct PendingStem{job:u64,epoch:u64,files:Vec<PathBuf>}

struct Engine {
    exe: PathBuf,
    asset: PathBuf,
    three_way: bool,
}

pub fn available()->bool{bundle(false).is_some()}
pub fn three_way_available()->bool{bundle(true).is_some()}
fn bundle(three_way: bool) -> Option<Engine> {
    let exe = std::env::current_exe().ok()?;
    let root = exe.parent()?;
    if three_way {
        let root = root.join("Three Stem Engine");
        let exe = root.join(if cfg!(windows) { "node.exe" } else { "node" });
        let asset = root.join("mrx-sidecar.mjs");
        let weights = root.join("models").join("mrx").join("mrx.int8.onnx");
        return (exe.is_file() && asset.is_file() && weights.is_file())
            .then_some(Engine { exe, asset, three_way });
    }
    let root = root.join("Stem Engine");
    let exe = root.join(if cfg!(windows) { "demucs-onnx.exe" } else { "demucs-onnx" });
    let asset = root.join("models").join("htdemucs.onnx");
    (exe.is_file() && asset.is_file() && asset.with_extension("json").is_file())
        .then_some(Engine { exe, asset, three_way })
}
fn io<T>(r:std::io::Result<T>)->std::result::Result<T,String>{r.map_err(|e|e.to_string())}
fn cancelled(job:&Job)->std::result::Result<(),String>{
    if job.progress.cancel.load(Ordering::Relaxed){Err("Stem separation cancelled".into())}else{Ok(())}
}
/// Float stereo WAV with a fixed known length, written incrementally.
fn wav_create(path:&Path,frames:usize)->std::result::Result<std::fs::File,String>{
    let bytes=frames.checked_mul(8).and_then(|n|u32::try_from(n).ok()).filter(|n|*n<=u32::MAX-36).ok_or("WAV exceeds 4 GiB")?;
    let mut f=io(std::fs::OpenOptions::new().write(true).create_new(true).open(path))?;
    io(f.write_all(b"RIFF"))?;io(f.write_all(&(bytes+36).to_le_bytes()))?;
    io(f.write_all(b"WAVEfmt "))?;io(f.write_all(&16u32.to_le_bytes()))?;
    io(f.write_all(&3u16.to_le_bytes()))?;io(f.write_all(&2u16.to_le_bytes()))?;
    io(f.write_all(&SR.to_le_bytes()))?;io(f.write_all(&(SR*8).to_le_bytes()))?;
    io(f.write_all(&8u16.to_le_bytes()))?;io(f.write_all(&32u16.to_le_bytes()))?;
    io(f.write_all(b"data"))?;io(f.write_all(&bytes.to_le_bytes()))?;
    Ok(f)
}
fn write_frames(f:&mut std::fs::File,frames:&[[f32;2]])->std::result::Result<(),String>{
    let mut buf=Vec::with_capacity(8*8192);
    for part in frames.chunks(8192){
        buf.clear();for x in part{for s in x{buf.extend_from_slice(&s.to_le_bytes());}}
        io(f.write_all(&buf))?;
    }Ok(())
}
/// Read only the wanted float samples from the sidecar's WAV. Validate format and chunk bounds.
fn wav_read(path:&Path,offset:usize,n:usize)->std::result::Result<Vec<[f32;2]>,String>{
    let mut f=io(std::fs::File::open(path))?;let length=io(f.metadata())?.len();
    let mut header=[0u8;12];io(f.read_exact(&mut header))?;
    if &header[..4]!=b"RIFF"||&header[8..]!=b"WAVE"{return Err("Invalid stem WAV".into());}
    let mut format=false;
    let mut data=None;
    let mut pos=12u64;
    while pos+8<=length{
        io(f.seek(SeekFrom::Start(pos)))?;let mut h=[0u8;8];io(f.read_exact(&mut h))?;
        let size=u32::from_le_bytes([h[4], h[5], h[6], h[7]]) as u64;
        let start=pos+8;
        if start+size>length{return Err("Truncated stem WAV".into());}
        if &h[..4]==b"fmt "&&size>=16{
            let mut b=[0u8;16];io(f.read_exact(&mut b))?;
            let tag=u16::from_le_bytes([b[0],b[1]]);
            let float=if tag==0xfffe&&size>=40{
                let mut ext=[0u8;24];io(f.read_exact(&mut ext))?;
                ext[8..24]==[3,0,0,0,0,0,16,0,128,0,0,170,0,56,155,113]
            }else{tag==3};
            format=float&&u16::from_le_bytes([b[2],b[3]])==2&&u32::from_le_bytes([b[4], b[5], b[6], b[7]])==SR&&u16::from_le_bytes([b[14],b[15]])==32;
        }else if &h[..4]==b"data"{data=Some((start,size));}
        pos=start+size+(size&1);
        if format&&data.is_some(){break;}
    }
    let (start,size)=data.ok_or("Missing stem audio data")?;
    let a=(offset as u64)*8;let count=(n as u64)*8;
    if !format||a+count>size{return Err("Unexpected stem audio format or duration".into());}
    io(f.seek(SeekFrom::Start(start+a)))?;
    let mut frames=vec![[0.0;2];n];
    let mut bytes=vec![0u8;8192*8];
    for part in frames.chunks_mut(8192){
        let b=&mut bytes[..part.len()*8];io(f.read_exact(b))?;
        for (dst,src) in part.iter_mut().zip(b.chunks_exact(8)){
            for c in 0..2{let i=c*4;let v=f32::from_le_bytes([src[i],src[i+1],src[i+2],src[i+3]]);dst[c]=if v.is_finite(){v}else{0.0};}
        }
    }Ok(frames)
}
struct WorkDir{path:PathBuf,keep:bool}
impl Drop for WorkDir{fn drop(&mut self){if !self.keep{let _=std::fs::remove_dir_all(&self.path);}}}
fn unique_dir()->std::result::Result<WorkDir,String>{
    let root=crate::autosave::default_data_dir().ok_or("No FilmCraft data directory")?.join("Separated Audio");
    io(std::fs::create_dir_all(&root))?;
    let stamp=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(|e|e.to_string())?.as_millis();
    for n in 0..1000{
        let path=root.join(format!("Stems-{stamp}-{n}"));
        match std::fs::create_dir(&path){
            Ok(())=>return Ok(WorkDir{path,keep:false}),
            Err(e) if e.kind()==std::io::ErrorKind::AlreadyExists=>continue,
            Err(e)=>return Err(e.to_string()),
        }
    }Err("No unused separation folder".into())
}
fn run_sidecar(engine:&Engine,input:&Path,out:&Path,job:&Job,threads:usize)->std::result::Result<(),String>{
    use std::process::{Command,Stdio};
    let log_path=out.join("separation.log");
    io(std::fs::create_dir_all(out))?;
    let stdout=io(std::fs::File::create(&log_path))?;
    let stderr=io(stdout.try_clone())?;
    let mut cmd=Command::new(&engine.exe);
    if engine.three_way {
        cmd.arg(&engine.asset).arg(input).arg(out.join("three")).arg(threads.to_string()).env_remove("NODE_OPTIONS");
    } else {
        cmd.arg("separate").arg(input).arg("-m").arg(&engine.asset).arg("-o").arg(out)
            .args(["--two-stems","vocals","--format","float","--device","cpu","--batch","1","--no-pipeline","--threads"])
            .arg(threads.to_string()).env("RAYON_NUM_THREADS",threads.to_string());
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::from(stdout)).stderr(Stdio::from(stderr));
    #[cfg(windows)]{use std::os::windows::process::CommandExt;cmd.creation_flags(0x08000000);}
    let mut child=io(cmd.spawn())?;
    loop{
        if cancelled(job).is_err(){let _=child.kill();let _=child.wait();return Err("Stem separation cancelled".into());}
        if let Some(status)=io(child.try_wait())?{
            if status.success(){return Ok(());}
            let message=std::fs::read_to_string(&log_path).unwrap_or_default();
            return Err(format!("Separation engine failed: {}",message.lines().rev().take(4).collect::<Vec<_>>().join(" ")));
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}
fn separate(s:&mut Session,p:&Value)->Result<Value>{
    let cmd="audio.separateStems";
    if !s.stem_jobs.is_empty()||!s.speech_jobs.is_empty()||s.silence_job.is_some(){return Err(bad(cmd,"Finish or cancel the current audio analysis first"));}
    if cfg!(target_arch="wasm32")||s.services.export_in_memory(){return Err(bad(cmd,"Native desktop required"));}
    let three_way = match p.get("mode").and_then(Value::as_str) {
        None | Some("vocals_background") => false,
        Some("dialogue_music_effects") => true,
        Some(_) => return Err(bad(cmd, "Use vocals_background or dialogue_music_effects")),
    };
    let engine=bundle(three_way).ok_or_else(||bad(cmd,if three_way{
        "The offline three-way separator is not installed"
    }else{
        "The offline Stem Engine bundle is not installed; use the complete Windows portable package"
    }))?;
    let ids=crate::essential_sound::targets(s,p);
    if ids.len()!=1{return Err(bad(cmd,"Select one video or audio clip (with linked audio)"));}
    let (_,clip)=s.active_sequence().and_then(|q|q.find_item(ids[0])).ok_or_else(||bad(cmd,"No audio clip"))?;
    if clip.reverse||clip.frame_hold.is_some()||(clip.speed-1.0).abs()>1e-9{return Err(bad(cmd,"Select a forward clip at normal speed"));}
    let src=s.source(clip.item).ok_or_else(||bad(cmd,"Source media unavailable"))?;
    let n=clip.duration.to_units_floor(SR as i64).max(0) as usize;
    if n==0||n>SR as usize*3600{return Err(bad(cmd,"Select up to one hour of audio"));}
    let offset=clip.source_in.to_units_floor(SR as i64);
    let threads=p.get("threads").and_then(Value::as_u64).unwrap_or(2).clamp(1,4) as usize;
    let mut dir=unique_dir().map_err(EngineError::Other)?;
    let (names, stems, action, chunk): (&[&str], &[&str], &str, usize) = if three_way {
        (&["Dialogue.wav","Music.wav","Sound effects.wav"], &["dialogue.wav","music.wav","effects.wav"], "Separate dialogue, music and effects", 24 * SR as usize)
    } else {
        (&["Vocals.wav","Music and sound effects.wav"], &["vocals.wav","no_vocals.wav"], "Separate vocals and background", CHUNK)
    };
    let files: Vec<_> = names.iter().map(|name| dir.path.join(name)).collect();
    let worker_files=files.clone();let job=speech_job(s,action.into());let worker=job.clone();let id=job.id;
    job.progress.total.store(n as u64,Ordering::Relaxed);
    let run=move||{
        let started=web_time::Instant::now();
        let result=(||->std::result::Result<String,String>{
            let mut output=worker_files.iter().map(|f| wav_create(f, n)).collect::<std::result::Result<Vec<_>,_>>()?;
            let mut previous=vec![Vec::<[f32;2]>::new();stems.len()];
            for a in (0..n).step_by(chunk){
                cancelled(&worker)?;
                let b=(a+chunk).min(n);
                let read_a=a.saturating_sub(CONTEXT);
                let read_b=(b+CONTEXT).min(n);
                let input=dir.path.join("source.wav");
                let temp=dir.path.join("work");
                *speech_lock(&worker.progress.status)=format!("Reading audio {:.0}–{:.0} seconds",a as f64/SR as f64,b as f64/SR as f64);
                let mut wav=wav_create(&input,read_b-read_a)?;
                for pos in (read_a..read_b).step_by(SR as usize){
                    cancelled(&worker)?;
                    let len=(read_b-pos).min(SR as usize);
                    let audio=src.audio(offset+pos as i64,len,SR).map_err(|e|e.to_string())?;
                    let l=audio.channels.first().ok_or("No decoded audio")?;
                    let r=audio.channels.get(1).unwrap_or(l);
                    let frames=(0..len).map(|i|[*l.get(i).unwrap_or(&0.0),*r.get(i).unwrap_or(&0.0)]).collect::<Vec<_>>();
                    write_frames(&mut wav,&frames)?;
                }
                drop(wav);
                *speech_lock(&worker.progress.status)=format!("Separating section {} / {}",a/chunk+1,n.div_ceil(chunk));
                run_sidecar(&engine,&input,&temp,&worker,threads)?;
                // Blend a quarter-second on each chunk boundary, with two seconds of model context.
                let tail=if b<n{FADE.min(n-b)}else{0};
                for (k,name) in stems.iter().enumerate(){
                    let path=if three_way { temp.join("three").join(name) } else { temp.join("source").join(name) };
                    let mut frames=wav_read(&path,a-read_a,b-a+tail)?;
                    for (i,(old,new)) in previous[k].iter().zip(&mut frames).enumerate(){
                        let f=(i+1) as f32/(previous[k].len()+1) as f32;
                        for c in 0..2{new[c]=old[c]*(1.0-f)+new[c]*f;}
                    }
                    previous[k]=frames.split_off(b-a);
                    write_frames(&mut output[k],&frames)?;
                }
                io(std::fs::remove_file(&input))?;io(std::fs::remove_dir_all(&temp))?;
                worker.progress.done.store(b as u64,Ordering::Relaxed);
            }
            for f in &mut output{io(f.sync_all())?;}
            dir.keep=true;
            Ok(if three_way {"Dialogue, music and effects separated"} else {"Vocals and background separated"}.into())
        })();
        finish_speech_job(&worker,result,started.elapsed().as_secs_f64());
    };
    let run=crate::export_tools::guard_job(job.progress.clone(),job.result.clone(),run);
    std::thread::Builder::new().name("filmcraft-stems".into()).spawn(run).map_err(|e|EngineError::Other(e.to_string()))?;
    s.stem_jobs.push(PendingStem{job:id,epoch:s.document_epoch,files});s.jobs.push(job);
    Ok(json!({"job":id}))
}
pub fn poll(s:&mut Session){
    let mut i=0;
    while i<s.stem_jobs.len(){
        let j=s.jobs.iter().find(|j|j.id==s.stem_jobs[i].job);
        if j.is_some_and(|j|!j.progress.finished.load(Ordering::Acquire)){i+=1;continue;}
        let success=j.is_some_and(|j|speech_lock(&j.result).as_ref().is_some_and(|r|r.is_ok()));
        let p=s.stem_jobs.remove(i);
        if !success{continue;}
        if p.epoch!=s.document_epoch{s.toast("Separated audio saved to disk; original project changed");continue;}
        let result=s.edit_group("Import separated audio",|s|{
            for f in &p.files{crate::commands::import_streamed(s,&f.to_string_lossy(),None)?;}Ok(())
        });
        match result{Ok(())=>s.toast(if p.files.len() == 3 {"Dialogue, music and effects imported into Project"} else {"Vocals and background tracks imported into Project"}),Err(e)=>s.error_toast("audio.separateStems",e.to_string())}
    }
}
pub fn commands()->Vec<CommandSpec>{
    vec![CommandSpec{id:"audio.separateStems",label:"Separate vocals and background",menu:&["Clip","Audio Options"],shortcut:None,params:r#"{"clips":[id]?,"threads":n?,"mode":"vocals_background"|"dialogue_music_effects"?}"#,enabled:has_seq,run:separate,journal:false,named:crate::commands::NamedKeys::NONE}]
}
