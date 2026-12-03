//! Warm TTS benchmark: load once, then time the same line several times (first run is cold).
use std::time::Instant;
use yapfc_engine::speech::*;

fn main() -> anyhow::Result<()> {
    yapfc_engine::perf::no_throttle();
    let m = Models::new(std::env::var("YAPFC_MODELS").unwrap_or("../models".into()));
    let t0 = Instant::now();
    let tts = Tts::new(&m)?;
    println!("load {:?}", t0.elapsed());
    for (name, line) in [
        ("short ", "Hey, it's Claude. The deploy finished."),
        ("long  ", "The migration finished without errors, but three files failed. Do you want me to deploy it now, or wait until you have had a look?"),
    ] {
        for run in 0..3 {
            let t = Instant::now();
            let (s, rate) = tts.speak(line)?;
            let (took, secs) = (t.elapsed().as_secs_f32(), s.len() as f32 / rate as f32);
            println!("{name} run{run}: {secs:.1}s audio in {took:.2}s  RTF {:.2}", took / secs);
        }
    }
    Ok(())
}
