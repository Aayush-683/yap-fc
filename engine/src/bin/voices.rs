//! Renders the same line in several Kokoro voices as phone-quality WAVs (8 kHz µ-law round trip)
//! so they can be compared by ear, and prints how long each took.
use std::time::Instant;
use yapfc_engine::speech::*;

fn main() -> anyhow::Result<()> {
    let m = Models::new(std::env::var("YAPFC_MODELS").unwrap_or("../models".into()));
    let line = "Hey Aayush, it's Claude. The Postgres migration finished without errors, but 3 files failed with error 404. I ran kubectl on the webhook service in 2026. Do you want me to deploy it to production now, or wait until you have had a look?";
    let line = std::env::var("YAPFC_LINE").unwrap_or(line.into());
    let line = line.as_str();
    // usage: voices <sid>...   env YAPFC_PREFIX (file prefix), YAPFC_SOFT=1 (band-limit to ~2.9 kHz)
    const NAMES: [(i32, &str); 12] = [
        (3, "af_heart"), (2, "af_bella"), (11, "am_adam"), (12, "am_echo"), (13, "am_eric"), (14, "am_fenrir"),
        (15, "am_liam"), (16, "am_michael"), (17, "am_onyx"), (18, "am_puck"), (24, "bm_daniel"), (26, "bm_george"),
    ];
    let prefix = std::env::var("YAPFC_PREFIX").unwrap_or("fixed".into());
    let soft = std::env::var("YAPFC_SOFT").is_ok();
    let sids: Vec<i32> = std::env::args().skip(1).filter_map(|a| a.parse().ok()).collect();
    for (sid, name) in NAMES.into_iter().filter(|(s, _)| sids.contains(s)) {
        std::env::set_var("YAPFC_SPEAKER", sid.to_string());
        let t0 = Instant::now();
        let tts = Tts::new(&m)?;
        println!("Tts::new took {:?}; prepared: {}", t0.elapsed(), tts.prepare(line));
        let t = Instant::now();
        let (s, rate) = tts.speak(line)?;
        let took = t.elapsed();
        // 24k -> 6k -> 8k: the extra low-rate hop acts as a ~2.9 kHz low-pass
        let s8 = if soft { resample(&resample(&s, rate, 6000), 6000, 8000) } else { resample(&s, rate, 8000) };
        let phone = ulaw_to_f32(&f32_to_ulaw(&s8));
        let secs = s.len() as f32 / rate as f32;
        write_wav(&format!("{prefix}-{name}.wav"), &phone, 8000)?;
        println!("{name:11} {secs:.1}s audio in {took:?} (RTF {:.2})", took.as_secs_f32() / secs);
    }
    Ok(())
}

fn write_wav(path: &str, x: &[f32], rate: u32) -> anyhow::Result<()> {
    let pcm: Vec<u8> = x.iter().flat_map(|&v| ((v.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect();
    let mut w = Vec::new();
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + pcm.len() as u32).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes());
    w.extend_from_slice(&rate.to_le_bytes());
    w.extend_from_slice(&(rate * 2).to_le_bytes());
    w.extend_from_slice(&2u16.to_le_bytes());
    w.extend_from_slice(&16u16.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
    w.extend_from_slice(&pcm);
    std::fs::write(path, w)?;
    Ok(())
}
