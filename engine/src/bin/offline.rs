//! Offline proof (no phone): STT on the recorded call, TTS -> 8 kHz µ-law -> back, VAD segmentation.
use std::time::Instant;
use yapfc_engine::speech::*;

fn main() -> anyhow::Result<()> {
    let m = Models::new(std::env::var("YAPFC_MODELS").unwrap_or("../models".into()));

    let t = Instant::now();
    let stt = Stt::new(&m)?;
    let tts = Tts::new(&m)?;
    let vad = new_vad(&m)?;
    println!("models loaded in {:?}", t.elapsed());

    // 1. STT on the real phone recording (8 kHz) -> 16 kHz
    let (w8, sr) = read_wav_f32(std::path::Path::new("yapfc-spike.wav"))?;
    let w16 = resample(&w8, sr, 16000);
    let t = Instant::now();
    println!("STT ({:?}): {:?}", t.elapsed(), stt.transcribe(&w16));

    // 2. VAD end-of-turn segmentation on the same recording
    for c in w16.chunks(512) {
        if c.len() == 512 {
            vad.accept_waveform(c);
        }
    }
    vad.flush();
    let mut n = 0;
    while let Some(seg) = vad.front() {
        n += 1;
        println!("VAD segment {n}: {:.1}s", seg.samples().len() as f32 / 16000.0);
        vad.pop();
    }

    // 3. TTS -> 8 kHz -> µ-law -> decode; STT must read it back
    let line = "Hey, it's Claude. The kubectl migration for Postgres finished. Should I deploy it?";
    let t = Instant::now();
    let (s, rate) = tts.speak(line)?;
    let tts_ms = t.elapsed();
    let s8 = resample(&s, rate, 8000);
    let ulaw = f32_to_ulaw(&s8);
    let back = ulaw_to_f32(&ulaw);
    let rms = (back.iter().map(|x| x * x).sum::<f32>() / back.len() as f32).sqrt();
    println!("TTS {:?}: {:.1}s audio at {}Hz, phone rms {:.3}", tts_ms, back.len() as f32 / 8000.0, rate, rms);
    let t = Instant::now();
    println!("round-trip STT ({:?}): {:?}", t.elapsed(), stt.transcribe(&resample(&back, 8000, 16000)));
    Ok(())
}
