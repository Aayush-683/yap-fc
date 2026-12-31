//! Local speech: Parakeet (STT), Piper-VITS lexicon voice (TTS), Silero VAD, 8k<->16k resampling.
use anyhow::{anyhow, Result};
use sherpa_onnx::{
    GenerationConfig, OfflineRecognizer, OfflineRecognizerConfig, OfflineTts, OfflineTtsConfig,
    OfflineTtsKokoroModelConfig, OfflineTtsModelConfig, OfflineTtsVitsModelConfig,
    OfflineTransducerModelConfig, SpeakerEmbeddingExtractor, SpeakerEmbeddingExtractorConfig,
    SileroVadModelConfig, VadModelConfig, VoiceActivityDetector,
};
use std::path::{Path, PathBuf};

pub struct Models {
    dir: PathBuf,
}

impl Models {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }
    fn p(&self, rel: &str) -> String {
        self.dir.join(rel).to_string_lossy().into_owned()
    }
}

const STT_DIR: &str = "sherpa-onnx-nemo-parakeet_tdt_transducer_110m-en-36000-int8";

/// Writes the hotword list, and the vocabulary sherpa needs to split it into the model's tokens, next to the model.
fn write_hotwords(dir: &Path) -> std::io::Result<()> {
    let tokens = std::fs::read_to_string(dir.join("tokens.txt"))?;
    let vocab: String = tokens
        .lines()
        .filter_map(|l| l.rsplit_once(' '))
        .filter(|(t, _)| *t != "<blk>")
        .map(|(t, id)| format!("{t}\t-{id}\n"))
        .collect();
    std::fs::write(dir.join("bpe.vocab"), vocab)?;
    std::fs::write(dir.join("hotwords.txt"), include_str!("hotwords.txt"))
}

pub struct Stt {
    rec: OfflineRecognizer,
    spk: Option<SpeakerEmbeddingExtractor>,
    primary: Option<Voice>,
}

/// Cosine similarity of two voice embeddings.
fn cosine(a: &[f32], b: &[f32]) -> f32 {
    let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let n = |v: &[f32]| v.iter().map(|x| x * x).sum::<f32>().sqrt();
    dot / (n(a) * n(b)).max(1e-9)
}

/// Far-away voices and room noise sit near rms 0.004; the caller on the phone is ~0.05.
const MIN_RMS: f32 = 0.012;

fn too_quiet(samples: &[f32]) -> bool {
    let min = std::env::var("YAPFC_MIN_RMS").ok().and_then(|v| v.parse().ok()).unwrap_or(MIN_RMS);
    let rms = (samples.iter().map(|v| v * v).sum::<f32>() / samples.len().max(1) as f32).sqrt();
    rms < min
}

impl Stt {
    pub fn new(m: &Models) -> Result<Self> {
        let mut c = OfflineRecognizerConfig::default();
        let f = |name: &str| Some(m.p(&format!("{STT_DIR}/{name}")));
        c.model_config.transducer = OfflineTransducerModelConfig { encoder: f("encoder.int8.onnx"), decoder: f("decoder.int8.onnx"), joiner: f("joiner.int8.onnx") };
        c.model_config.tokens = f("tokens.txt");
        c.model_config.model_type = Some("nemo_transducer".into());
        // lean toward dev words ("GitHub", "prod"); if the lists cannot be written, plain decoding still works
        match write_hotwords(&m.dir.join(STT_DIR)) {
            Ok(()) => {
                c.decoding_method = Some("modified_beam_search".into());
                c.hotwords_file = f("hotwords.txt");
                c.hotwords_score = 1.5; // at 2.0 a lone "Stop" recording came back empty
                c.model_config.modeling_unit = Some("bpe".into());
                c.model_config.bpe_vocab = f("bpe.vocab");
            }
            Err(e) => tracing::warn!("dev-word list not used: {e}"),
        }
        c.model_config.provider = Some("cpu".into());
        c.model_config.num_threads = std::env::var("YAPFC_STT_THREADS").ok().and_then(|t| t.parse().ok()).unwrap_or(8);
        let rec = OfflineRecognizer::create(&c).ok_or_else(|| anyhow!("speech recognition model load failed"))?;
        let spk = SpeakerEmbeddingExtractor::create(&SpeakerEmbeddingExtractorConfig { model: Some(m.p("wespeaker_en_voxceleb_resnet34.onnx")), ..Default::default() });
        Ok(Self { rec, spk, primary: None })
    }

    /// Voice print of `samples` (16 kHz mono); None if the speaker model is missing or the clip is too short.
    pub fn embed(&self, samples: &[f32]) -> Option<Vec<f32>> {
        let x = self.spk.as_ref()?;
        let s = x.create_stream()?;
        s.accept_waveform(16000, samples);
        s.input_finished();
        if !x.is_ready(&s) {
            return None;
        }
        x.compute(&s)
    }

    /// The enrolled voice; `None` turns speaker filtering off.
    pub fn set_primary(&mut self, p: Option<Voice>) {
        self.primary = p.filter(|_| self.spk.is_some());
    }

    pub fn has_primary(&self) -> bool {
        self.primary.is_some()
    }

    /// Does `samples` sound like the enrolled voice? Always true when nothing is enrolled.
    pub fn is_primary(&self, samples: &[f32], min: f32) -> bool {
        let Some(p) = &self.primary else { return true };
        let sim = self.embed(samples).map(|e| best_match(p, &e));
        tracing::info!("barge-in voice check {sim:?} (min {min}, {:.1}s)", samples.len() as f32 / 16_000.0);
        sim.is_some_and(|s| s >= min)
    }

    /// `samples` are mono f32 at 16 kHz. Speech that is not the enrolled voice comes back as "".
    pub fn transcribe(&self, samples: &[f32]) -> String {
        self.transcribe_as(samples, false)
    }

    /// `trusted`: this turn is already known to be the caller's (they cut in and passed the voice
    /// check), so only the low floor applies.
    pub fn transcribe_as(&self, samples: &[f32], trusted: bool) -> String {
        if too_quiet(samples) {
            tracing::info!("too quiet to be the caller, dropped (rms {:.4})", (samples.iter().map(|v| v * v).sum::<f32>() / samples.len().max(1) as f32).sqrt());
            return String::new();
        }
        // clips under ~1.2 s give unreliable voice prints, so they pass unchecked
        if let (Some(p), true) = (&self.primary, samples.len() >= 19_200) {
            if let Some(e) = self.embed(samples) {
                let sim = best_match(p, &e);
                let min = spk_floor(samples.len(), trusted);
                tracing::info!("speaker match {sim:.2} (min {min})");
                if sim < min {
                    return String::new();
                }
            }
        }
        // quiet talkers: lift the peak to ~0.7, at most 20x
        let peak = samples.iter().fold(0f32, |a, &v| a.max(v.abs()));
        let gain = if peak > 1e-4 && peak < 0.35 { (0.7 / peak).min(20.0) } else { 1.0 };
        let boosted: Vec<f32> = samples.iter().map(|&v| (v * gain).clamp(-1.0, 1.0)).collect();
        let s = self.rec.create_stream();
        s.accept_waveform(16000, &boosted);
        self.rec.decode(&s);
        let raw = s.get_result().map(|r| r.text).unwrap_or_default();
        strip_tags(&raw)
    }
}

/// One print per kind of speech learned at enrollment (short words, sentences); the best one counts.
pub type Voice = Vec<Vec<f32>>;

fn best_match(v: &Voice, e: &[f32]) -> f32 {
    v.iter().map(|p| cosine(p, e)).fold(-1.0, f32::max)
}

/// How alike a turn must sound. Short clips score low even for the right person, so they get a lower bar.
fn spk_floor(samples: usize, trusted: bool) -> f32 {
    if trusted {
        0.15
    } else if samples < 48_000 {
        0.25
    } else {
        std::env::var("YAPFC_SPK_THRESH").ok().and_then(|v| v.parse().ok()).unwrap_or(0.4)
    }
}

/// Reads a saved voice print: the current list, or the single one older versions wrote.
pub fn parse_voice(json: &str) -> Option<Voice> {
    serde_json::from_str::<Voice>(json).ok().or_else(|| serde_json::from_str::<Vec<f32>>(json).ok().map(|p| vec![p]))
}

pub struct Tts {
    tts: OfflineTts,
    known: std::collections::HashSet<String>,
    /// Kokoro speaker id; the app changes it live (v1.0: 18 = am_puck).
    pub sid: i32,
}

impl Tts {
    /// Kokoro (natural, 11 voices) when its model is present, else the small Piper voice.
    /// `YAPFC_VOICE=piper` forces Piper; `YAPFC_SPEAKER` picks the Kokoro voice
    /// (9 bm_george, 10 bm_lewis, 6 am_michael, 5 am_adam, 1 af_bella, 7 bf_emma ...).
    pub fn new(m: &Models) -> Result<Self> {
        let want_kokoro = std::env::var("YAPFC_VOICE").map_or(true, |v| v != "piper");
        // v1.0 dir: YAPFC_V1_DIR overrides; full-precision `model.onnx` is used when present
        // full precision first: on this x86 CPU the int8 build ran 3.5x slower (RTF 1.35 vs 0.38)
        let v1_dir = std::env::var("YAPFC_V1_DIR").unwrap_or_else(|_| {
            ["kokoro-multi-lang-v1_0", "kokoro-int8-multi-lang-v1_0"]
                .into_iter()
                .find(|d| Path::new(&m.p(&format!("{d}/voices.bin"))).exists())
                .unwrap_or("kokoro-multi-lang-v1_0")
                .into()
        });
        let v1_file = ["model.onnx", "model.int8.onnx"].into_iter().find(|f| Path::new(&m.p(&format!("{v1_dir}/{f}"))).exists());
        let v1 = want_kokoro && v1_file.is_some();
        let threads: i32 = std::env::var("YAPFC_THREADS").ok().and_then(|t| t.parse().ok()).unwrap_or(8);
        let kokoro = v1 || (want_kokoro && Path::new(&m.p("kokoro-en-v0_19/model.onnx")).exists());
        // NOTE: never set `data_dir` (espeak-ng fallback): espeak-ng is GPL-3.
        let (lex_path, known) = if v1 {
            // v1.0's dictionary lacks many inflections ("errors", "wanted"): derive them
            build_lexicon(
                m,
                &format!("{v1_dir}/lexicon-us-en.txt"),
                "aayush ˈ ɑ j u ʃ\nzoho z ˈ O h ˌ O\npostgres p ˈ O s t ɡ ɹ ˌ ɛ s\nnon n ˈ ɑ n\n",
                true,
            )?
        } else {
            build_lexicon(m, "lexicon-en-us.txt", "aayush || ˈ ɑː j uː ʃ\n", false)?
        };
        let model = if v1 {
            OfflineTtsModelConfig {
                kokoro: OfflineTtsKokoroModelConfig {
                    model: Some(m.p(&format!("{v1_dir}/{}", v1_file.unwrap()))),
                    voices: Some(m.p(&format!("{v1_dir}/voices.bin"))),
                    tokens: Some(m.p(&format!("{v1_dir}/tokens.txt"))),
                    lexicon: Some(lex_path.clone()),
                    length_scale: 1.0,
                    ..Default::default()
                },
                num_threads: threads,
                debug: false,
                ..Default::default()
            }
        } else if kokoro {
            OfflineTtsModelConfig {
                kokoro: OfflineTtsKokoroModelConfig {
                    model: Some(m.p("kokoro-en-v0_19/model.onnx")),
                    voices: Some(m.p("kokoro-en-v0_19/voices.bin")),
                    tokens: Some(m.p("kokoro-en-v0_19/tokens.txt")),
                    lexicon: Some(lex_path.clone()),
                    length_scale: 1.0,
                    ..Default::default()
                },
                num_threads: 4,
                debug: false,
                ..Default::default()
            }
        } else {
            OfflineTtsModelConfig {
                vits: OfflineTtsVitsModelConfig {
                    model: Some(m.p("vits-piper-en_US-amy-low/en_US-amy-low.onnx")),
                    tokens: Some(m.p("vits-piper-en_US-amy-low/tokens.txt")),
                    lexicon: Some(lex_path.clone()),
                    noise_scale: 0.667,
                    noise_scale_w: 0.8,
                    length_scale: 1.0,
                    ..Default::default()
                },
                num_threads: 4,
                debug: false,
                ..Default::default()
            }
        };
        let default_sid = if v1 { 18 } else { 9 }; // am_puck / bm_george
        let sid = if kokoro { std::env::var("YAPFC_SPEAKER").ok().and_then(|s| s.parse().ok()).unwrap_or(default_sid) } else { 0 };
        let tts = OfflineTts::create(&OfflineTtsConfig { model, ..Default::default() })
            .ok_or_else(|| anyhow!("tts load failed"))?;
        Ok(Self { tts, known, sid })
    }

    /// The lexicon voice silently drops words it doesn't know, so respell tech words and
    /// spell out anything else unknown letter by letter.
    pub fn prepare(&self, text: &str) -> String {
        prepare_text(text, &self.known)
    }

    /// Returns (samples, sample_rate).
    pub fn speak(&self, text: &str) -> Result<(Vec<f32>, u32)> {
        self.speak_as(text, self.sid)
    }

    /// Same as `speak` with another speaker (voice previews).
    pub fn speak_as(&self, text: &str, sid: i32) -> Result<(Vec<f32>, u32)> {
        let text = &self.prepare(text);
        // pause length at commas and full stops; sherpa's default (0.2) sounds rushed at 16 kHz
        let pause = std::env::var("YAPFC_PAUSE").ok().and_then(|v| v.parse().ok()).unwrap_or(0.7);
        let g = GenerationConfig { sid, speed: 1.0, silence_scale: pause, ..Default::default() };
        let a = self
            .tts
            .generate_with_config::<fn(&[f32], f32) -> bool>(text, &g, None)
            .ok_or_else(|| anyhow!("tts generate failed"))?;
        Ok((a.samples().to_vec(), a.sample_rate() as u32))
    }
}

pub fn new_vad(m: &Models) -> Result<VoiceActivityDetector> {
    let mut s = SileroVadModelConfig::default();
    s.model = Some(m.p("silero_vad.onnx"));
    s.threshold = 0.5;
    s.min_silence_duration = 0.5; // end-of-turn = 0.5 s of silence
    s.min_speech_duration = 0.15; // a bare "go" or "yes" is short
    s.max_speech_duration = 12.0; // a hum can't hold the line for long
    s.window_size = 512;
    let cfg = VadModelConfig {
        silero_vad: s,
        ten_vad: Default::default(),
        sample_rate: 16000,
        num_threads: 1,
        provider: Some("cpu".into()),
        debug: false,
    };
    VoiceActivityDetector::create(&cfg, 60.0).ok_or_else(|| anyhow!("vad load failed"))
}

/// Linear-phase windowed-sinc resampler (used for 8k<->16k<->22.05k). Good enough for voice.
pub fn resample(x: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || x.is_empty() {
        return x.to_vec();
    }
    let ratio = to as f64 / from as f64;
    let cutoff = (ratio.min(1.0)) * 0.5 * 0.97; // normalized to input rate
    const HALF: isize = 24;
    let out_len = (x.len() as f64 * ratio) as usize;
    let mut out = Vec::with_capacity(out_len);
    for n in 0..out_len {
        let t = n as f64 / ratio;
        let c = t.floor() as isize;
        let mut acc = 0.0f64;
        for k in (c - HALF + 1)..=(c + HALF) {
            if k < 0 || k as usize >= x.len() {
                continue;
            }
            let d = t - k as f64;
            let sinc = if d.abs() < 1e-9 {
                2.0 * cutoff
            } else {
                (2.0 * std::f64::consts::PI * cutoff * d).sin() / (std::f64::consts::PI * d)
            };
            let w = 0.5 * (1.0 + (std::f64::consts::PI * d / HALF as f64).cos()); // Hann window
            acc += x[k as usize] as f64 * sinc * w;
        }
        out.push(acc as f32);
    }
    out
}

pub fn ulaw_to_f32(u: &[u8]) -> Vec<f32> {
    u.iter().map(|&b| crate::codec::ulaw_to_linear(b) as f32 / 32768.0).collect()
}

pub fn f32_to_ulaw(x: &[f32]) -> Vec<u8> {
    x.iter().map(|&s| crate::codec::linear_to_ulaw((s.clamp(-1.0, 1.0) * 32767.0) as i16)).collect()
}

pub fn read_wav_f32(path: &Path) -> Result<(Vec<f32>, u32)> {
    let w = sherpa_onnx::Wave::read(&path.to_string_lossy()).ok_or_else(|| anyhow!("wav read"))?;
    Ok((w.samples().to_vec(), w.sample_rate() as u32))
}

type Known = std::collections::HashSet<String>;

/// Makes text safe for a lexicon voice, which silently drops anything it can't look up:
/// numbers become words, camelCase/snake_case split, hard words are respelled, split into
/// known parts, or spelled out letter by letter.
fn prepare_text(text: &str, known: &Known) -> String {
    #[derive(PartialEq, Clone, Copy)]
    enum K {
        Letter,
        Digit,
    }
    let mut out = String::new();
    let mut tok = String::new();
    let mut kind = K::Letter;
    let flush = |tok: &mut String, kind: K, out: &mut String| {
        if tok.is_empty() {
            return;
        }
        if kind == K::Digit {
            out.push_str(&number_words(tok));
        } else {
            out.push_str(&speak_word(tok, known));
        }
        tok.clear();
    };
    let mut prev: Option<char> = None;
    for ch in text.chars() {
        let k = if ch.is_ascii_digit() {
            Some(K::Digit)
        } else if ch.is_alphabetic() || (ch == '\'' && !tok.is_empty()) {
            Some(K::Letter)
        } else {
            None
        };
        match k {
            Some(k) => {
                let camel = k == K::Letter && ch.is_uppercase() && prev.is_some_and(|p| p.is_lowercase());
                if !tok.is_empty() && (k != kind || camel) {
                    flush(&mut tok, kind, &mut out);
                    out.push(' ');
                }
                kind = k;
                tok.push(ch);
            }
            None => {
                flush(&mut tok, kind, &mut out);
                match ch {
                    '%' => out.push_str(" percent "),
                    '&' => out.push_str(" and "),
                    '+' => out.push_str(" plus "),
                    '=' => out.push_str(" equals "),
                    '@' => out.push_str(" at "),
                    '#' => out.push_str(" number "),
                    // quote marks make Kokoro clip the last words of the line and run about 3x slower
                    '"' | '“' | '”' => {}
                    _ => out.push(ch),
                }
            }
        }
        prev = Some(ch);
    }
    flush(&mut tok, kind, &mut out);
    out
}

/// Your own pronunciations ("word = how to say it", one per line), set from the settings window.
/// They win over the built-in respellings and over words the voice already knows.
static USER_SAYS: std::sync::RwLock<Vec<(String, String)>> = std::sync::RwLock::new(Vec::new());

pub fn set_pronunciations(text: &str) {
    let list = text
        .lines()
        .filter_map(|l| {
            let (k, v) = l.split_once('=')?;
            let (k, v) = (k.trim().to_lowercase(), v.trim().to_string());
            (!k.is_empty() && !v.is_empty()).then_some((k, v))
        })
        .collect();
    *USER_SAYS.write().unwrap() = list;
}

fn speak_word(word: &str, known: &Known) -> String {
    let core = word.to_lowercase();
    let core = core.trim_matches('\'');
    let mine = USER_SAYS.read().unwrap().iter().find(|(k, _)| k == core).map(|(_, v)| v.clone());
    match mine {
        Some(say) => say.split_whitespace().map(|w| speak_plain(w, known)).collect::<Vec<_>>().join(" "),
        None => speak_plain(word, known),
    }
}

fn speak_plain(word: &str, known: &Known) -> String {
    let lw = word.to_lowercase();
    let core = lw.trim_matches('\'');
    if core.is_empty() || known.contains(core) {
        return word.to_string();
    }
    // "mine's" is missing but sounds exactly like the derived plural "mines"
    if let Some(base) = core.strip_suffix("'s").filter(|b| known.contains(*b)) {
        return format!("{base}s");
    }
    if let Some(r) = respell(core).filter(|r| r.split_whitespace().all(|w| known.contains(&w.to_lowercase()))) {
        return r.to_string();
    }
    if let Some(parts) = split_compound(core, known) {
        return parts.join(" ");
    }
    // a name like "zoho": say it syllable by syllable
    if (4..=24).contains(&core.len()) && core.chars().filter(|c| "aeiou".contains(*c)).count() >= 2 {
        if let Some(parts) = sound_out(core).filter(|p| p.iter().all(|w| known.contains(w))) {
            return parts.join(" ");
        }
    }
    core.chars().filter(|c| c.is_alphabetic()).map(|c| c.to_string()).collect::<Vec<_>>().join(" ")
}

// (spelling, sound), in Kokoro v1.0's phonemes
const ONSETS: &[(&str, &str)] = &[
    ("", ""), ("b", "b"), ("c", "k"), ("d", "d"), ("f", "f"), ("g", "ɡ"), ("h", "h"), ("j", "ʤ"), ("k", "k"), ("l", "l"), ("m", "m"),
    ("n", "n"), ("p", "p"), ("r", "ɹ"), ("s", "s"), ("t", "t"), ("v", "v"), ("w", "w"), ("y", "j"), ("z", "z"), ("ch", "ʧ"), ("sh", "ʃ"),
    ("th", "θ"), ("ph", "f"), ("bh", "b"), ("dh", "d"), ("kh", "k"), ("br", "b ɹ"), ("dr", "d ɹ"), ("fr", "f ɹ"), ("gr", "ɡ ɹ"),
    ("kr", "k ɹ"), ("pr", "p ɹ"), ("tr", "t ɹ"), ("bl", "b l"), ("fl", "f l"), ("pl", "p l"), ("sl", "s l"), ("sp", "s p"), ("st", "s t"),
];
// (spelling, sound in an open syllable, sound before a consonant)
const VOWELS: &[(&str, &str, &str)] = &[
    ("a", "ɑ", "æ"), ("e", "A", "ɛ"), ("i", "i", "ɪ"), ("o", "O", "ɑ"), ("u", "u", "ʌ"), ("aa", "ɑ", "ɑ"), ("ee", "i", "i"),
    ("oo", "u", "u"), ("ai", "A", "A"), ("ay", "A", "A"), ("ea", "i", "i"), ("oa", "O", "O"), ("ou", "W", "W"), ("au", "W", "W"),
];
const CODAS: &[(&str, &str)] = &[
    ("", ""), ("b", "b"), ("d", "d"), ("f", "f"), ("g", "ɡ"), ("k", "k"), ("l", "l"), ("m", "m"), ("n", "n"), ("p", "p"), ("r", "ɹ"),
    ("s", "s"), ("t", "t"), ("v", "v"), ("x", "k s"), ("z", "z"), ("ck", "k"), ("ch", "ʧ"), ("sh", "ʃ"), ("th", "θ"), ("ng", "ŋ"),
];
const SYL: &str = "qq"; // keeps these entries from shadowing real words

/// Lexicon lines for every onset + vowel + coda, so an unknown name can be put together.
fn syllables() -> String {
    let mut out = String::new();
    for (o, os) in ONSETS {
        for (v, open, closed) in VOWELS {
            for (c, cs) in CODAS {
                let vs = if c.is_empty() { open } else { closed };
                let sound = [os, "ˈ", vs, cs].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ");
                out.push_str(&format!("{SYL}{o}{v}{c} {sound}\n"));
            }
        }
    }
    out
}

/// "zoho" -> ["qqzo", "qqho"]; None if some stretch is not a syllable we have.
fn sound_out(word: &str) -> Option<Vec<String>> {
    if word.is_empty() {
        return Some(Vec::new());
    }
    // longest first; a consonant goes to the next syllable when a vowel follows it
    let longest = |mut l: Vec<&'static str>| {
        l.sort_by_key(|x| std::cmp::Reverse(x.len()));
        l
    };
    for o in longest(ONSETS.iter().map(|x| x.0).collect()) {
        let Some(after) = word.strip_prefix(o) else { continue };
        for v in longest(VOWELS.iter().map(|x| x.0).collect()) {
            let Some(rest) = after.strip_prefix(v) else { continue };
            let mut codas = longest(CODAS.iter().map(|x| x.0).collect());
            codas.rotate_right(1); // "" first
            for c in codas {
                let Some(tail) = rest.strip_prefix(c) else { continue };
                if let Some(mut parts) = sound_out(tail) {
                    parts.insert(0, format!("{SYL}{o}{v}{c}"));
                    return Some(parts);
                }
            }
        }
    }
    None
}

/// "webhook" -> ["web", "hook"]; two known parts first, then three. Parts are >= 3 letters.
fn split_compound<'a>(s: &'a str, known: &Known) -> Option<Vec<&'a str>> {
    if !s.is_ascii() || s.len() < 6 {
        return None;
    }
    for i in (3..=s.len() - 3).rev() {
        if known.contains(&s[..i]) && known.contains(&s[i..]) {
            return Some(vec![&s[..i], &s[i..]]);
        }
    }
    for i in (3..=s.len() - 6).rev() {
        if known.contains(&s[..i]) {
            if let Some(mut rest) = split_compound(&s[i..], known) {
                let mut v = vec![&s[..i]];
                v.append(&mut rest);
                return Some(v);
            }
        }
    }
    None
}

const ONES: [&str; 20] = [
    "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve",
    "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen",
];
const TENS: [&str; 10] = ["", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"];

fn below_1000(n: u32) -> String {
    let mut parts = Vec::new();
    if n >= 100 {
        parts.push(format!("{} hundred", ONES[(n / 100) as usize]));
    }
    let r = n % 100;
    if r >= 20 {
        parts.push(if r % 10 == 0 { TENS[(r / 10) as usize].to_string() } else { format!("{} {}", TENS[(r / 10) as usize], ONES[(r % 10) as usize]) });
    } else if r > 0 || n == 0 {
        parts.push(ONES[r as usize].to_string());
    }
    parts.join(" ")
}

/// Digits -> English. Years (1100-1999, 2010-2099) read as pairs; leading zeros and very long
/// numbers (ids, phone numbers) read digit by digit.
fn number_words(d: &str) -> String {
    let digit_by_digit = |d: &str| d.bytes().map(|b| ONES[(b - b'0') as usize]).collect::<Vec<_>>().join(" ");
    if (d.len() > 1 && d.starts_with('0')) || d.len() > 9 {
        return digit_by_digit(d);
    }
    let n: u32 = d.parse().unwrap_or(0);
    if d.len() == 4 && ((1100..=1999).contains(&n) || (2010..=2099).contains(&n)) {
        let (hi, lo) = (n / 100, n % 100);
        return match lo {
            0 => format!("{} hundred", below_1000(hi)),
            1..=9 => format!("{} oh {}", below_1000(hi), ONES[lo as usize]),
            _ => format!("{} {}", below_1000(hi), below_1000(lo)),
        };
    }
    let mut parts = Vec::new();
    for (div, name) in [(1_000_000_000, "billion"), (1_000_000, "million"), (1000, "thousand")] {
        if n >= div {
            parts.push(format!("{} {name}", below_1000(n / div % 1000)));
        }
    }
    if n % 1000 > 0 || n == 0 {
        parts.push(below_1000(n % 1000));
    }
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn far_noise_is_dropped_but_a_normal_voice_is_not() {
        let tone = |amp: f32| -> Vec<f32> { (0..16_000).map(|i| amp * (i as f32 * 0.3).sin()).collect() };
        assert!(too_quiet(&tone(0.006))); // rms ~0.004, the "tomorrow" clip
        assert!(!too_quiet(&tone(0.07))); // rms ~0.05, the caller
        assert!(too_quiet(&[]));
    }
    fn known(words: &[&str]) -> Known {
        words.iter().map(|w| w.to_string()).collect()
    }
    #[test]
    fn user_pronunciations_win() {
        let k = known(&["cube", "control", "tally", "run", "now"]);
        set_pronunciations("Kubectl = cube control\ntally = tal ee\nbad line\n= nothing");
        assert_eq!(prepare_text("run kubectl now", &k), "run cube control now");
        assert_eq!(prepare_text("tally", &k), "t a l e e"); // unknown replacement words are spelled out
        set_pronunciations("");
        assert_eq!(prepare_text("tally", &k), "tally");
    }
    #[test]
    fn readme_is_two_words_not_six_letters() {
        let k = known(&["the", "read", "me", "to", "do"]);
        assert_eq!(prepare_text("the readme", &k), "the read me");
        assert_eq!(prepare_text("README", &k), "read me");
        assert_eq!(prepare_text("todo", &k), "to do");
    }
    #[test]
    fn dev_and_prod_are_not_spelled_out() {
        let k = known(&["for", "development", "production"]);
        assert_eq!(prepare_text("for dev.", &k), "for development.");
        assert_eq!(prepare_text("for prod", &k), "for production");
    }
    #[test]
    fn quotes_are_dropped() {
        let k = known(&["say", "thanks", "bye", "hi"]);
        assert_eq!(prepare_text("say \"thanks, bye\".", &k), "say thanks, bye.");
        assert_eq!(prepare_text("say “hi”", &k), "say hi");
    }
    #[test]
    fn numbers() {
        let k = known(&[]);
        assert_eq!(prepare_text("3", &k), "three");
        assert_eq!(prepare_text("404", &k), "four hundred four");
        assert_eq!(prepare_text("2026", &k), "twenty twenty six");
        assert_eq!(prepare_text("2005", &k), "two thousand five");
        assert_eq!(prepare_text("1500", &k), "fifteen hundred");
        assert_eq!(prepare_text("100000", &k), "one hundred thousand");
        assert_eq!(prepare_text("007", &k), "zero zero seven");
        assert_eq!(prepare_text("50%", &k), "fifty percent ");
    }
    #[test]
    fn words() {
        let k: Known = super::syllables().lines().filter_map(|l| l.split(' ').next().map(String::from)).collect();
        assert_eq!(super::speak_plain("Zoho", &k), "qqzo qqho");
        assert_eq!(super::speak_plain("razorpay", &k), "qqra qqzor qqpay");
        assert_eq!(super::speak_plain("xyz", &k), "x y z"); // too short, no vowels: still spelled
        let k = known(&["get", "user", "name", "web", "hook", "it's", "errors", "mine"]);
        assert_eq!(prepare_text("mine's", &k), "mines");
        assert_eq!(prepare_text("getUserName", &k), "get User Name");
        assert_eq!(prepare_text("get_user_name", &k), "get_user_name");
        assert_eq!(prepare_text("webhook", &k), "web hook");
        assert_eq!(prepare_text("it's errors", &k), "it's errors");
        assert_eq!(prepare_text("xqzv", &k), "x q z v");
        assert_eq!(prepare_text("v2", &k), "v two");
    }
}

/// For every `word phonemes` entry, derives `-s`, `-ed` and `-ing` forms that the dictionary
/// lacks, using the dictionary's own phoneme rules ("boxes" = ... s ᵻ z, "walked" = ... t).
/// Real entries always win: only missing words are added.
fn missing_inflections(text: &str) -> String {
    use std::collections::HashSet;
    const SIB: [&str; 6] = ["s", "z", "ʃ", "ʒ", "ʧ", "ʤ"];
    const VOICELESS_S: [&str; 5] = ["p", "t", "k", "f", "θ"];
    const VOICELESS_ED: [&str; 7] = ["p", "k", "f", "θ", "s", "ʃ", "ʧ"];
    let have: HashSet<&str> = text.lines().filter_map(|l| l.split_whitespace().next()).collect();
    let mut made: HashSet<String> = HashSet::new();
    let mut out = String::new();
    let mut emit = |word: String, ph: &[&str], suffix: &[&str]| {
        if !have.contains(word.as_str()) && made.insert(word.clone()) {
            out.push_str(&word);
            for p in ph.iter().chain(suffix) {
                out.push(' ');
                out.push_str(p);
            }
            out.push('\n');
        }
    };
    for l in text.lines() {
        let mut it = l.split_whitespace();
        let Some(w) = it.next() else { continue };
        let ph: Vec<&str> = it.collect();
        let Some(&last) = ph.last() else { continue };
        if w.len() < 3 || !w.bytes().all(|b| b.is_ascii_lowercase()) {
            continue;
        }
        let ends = |s: &str| w.ends_with(s);
        let cons_y = ends("y") && !matches!(w.as_bytes()[w.len() - 2], b'a' | b'e' | b'i' | b'o' | b'u');
        let stem_y = &w[..w.len() - 1];
        // -s
        let s_suffix: &[&str] =
            if SIB.contains(&last) { &["ᵻ", "z"] } else if VOICELESS_S.contains(&last) { &["s"] } else { &["z"] };
        let plural = if ends("s") || ends("x") || ends("z") || ends("ch") || ends("sh") {
            format!("{w}es")
        } else if cons_y {
            format!("{stem_y}ies")
        } else {
            format!("{w}s")
        };
        emit(plural, &ph, s_suffix);
        // -ed
        let ed_suffix: &[&str] = if last == "t" || last == "d" {
            &["ᵻ", "d"]
        } else if VOICELESS_ED.contains(&last) {
            &["t"]
        } else {
            &["d"]
        };
        let past = if ends("e") {
            format!("{w}d")
        } else if cons_y {
            format!("{stem_y}ied")
        } else {
            format!("{w}ed")
        };
        emit(past, &ph, ed_suffix);
        // -ing
        let gerund = if ends("e") && !ends("ee") && !ends("ye") && !ends("oe") {
            format!("{}ing", &w[..w.len() - 1])
        } else {
            format!("{w}ing")
        };
        emit(gerund, &ph, &["ɪ", "ŋ"]);
    }
    out
}

/// Stock lexicon + built-in names (in that model's own phoneme format) + user `pronounce.txt`
/// (same format as the active dictionary), written to `lexicon-merged.txt`.
/// Returns its path and the set of known words.
fn build_lexicon(
    m: &Models,
    base: &str,
    builtin: &str,
    inflect: bool,
) -> Result<(String, std::collections::HashSet<String>)> {
    let mut text = std::fs::read_to_string(m.p(base))?;
    if !text.ends_with('\n') {
        text.push('\n');
    }
    if inflect {
        let extra = missing_inflections(&text);
        text.push_str(&extra);
        text.push_str(&syllables()); // v1.0 phonemes only
    }
    text.push_str(builtin);
    if let Ok(extra) = std::fs::read_to_string(m.p("pronounce.txt")) {
        text.push_str(&extra);
        text.push('\n');
    }
    let known = text.lines().filter_map(|l| l.split_whitespace().next().map(|w| w.to_lowercase())).collect();
    let path = m.p("lexicon-merged.txt");
    std::fs::write(&path, &text)?;
    Ok((path, known))
}

fn respell(w: &str) -> Option<&'static str> {
    Some(match w {
        "kubectl" => "cube control",
        "kubernetes" => "coo burr net ease",
        "postgres" => "post gress",
        "postgresql" => "postgres sequel",
        "nginx" => "engine x",
        "sqlite" => "sequel lite",
        "mysql" => "my sequel",
        "api" | "apis" => "A P I",
        "json" => "jason",
        "yaml" => "yam mull",
        "oauth" => "oh auth",
        "async" => "a sink",
        "config" => "con fig",
        "repo" => "ree po",
        "github" => "git hub",
        "npm" => "N P M",
        "cli" => "C L I",
        "ui" => "U I",
        "sso" => "S S O",
        "tauri" => "tow ree",
        "linphone" => "lin phone",
        "docker" => "dock er",
        "redis" => "red is",
        "mongodb" => "mon go D B",
        "tally" => "tally",
        "readme" => "read me",
        "todo" => "to do",
        // Kokoro has no sound for these and spells them out; the long forms mean the same
        "dev" => "development",
        "devs" => "developers",
        "prod" => "production",
        _ => return None,
    })
}

/// Whisper hallucinates "[BLANK_AUDIO]", "[buzzing]", "(music)" on noise: drop bracketed tags.
fn strip_tags(t: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    for ch in t.chars() {
        match ch {
            '[' | '(' => depth += 1,
            ']' | ')' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Stateful 8k -> 16k upsampler (linear). The phone signal has nothing above 4 kHz, so images
/// are harmless for VAD and Whisper.
#[derive(Default)]
pub struct Upsampler {
    prev: f32,
}

impl Upsampler {
    pub fn push(&mut self, x: &[f32]) -> Vec<f32> {
        let mut out = Vec::with_capacity(x.len() * 2);
        for &v in x {
            out.push((self.prev + v) * 0.5);
            out.push(v);
            self.prev = v;
        }
        out
    }
}

#[cfg(test)]
mod speaker_tests {
    use super::cosine;

    #[test]
    fn cosine_is_one_for_same_and_zero_for_orthogonal() {
        assert!((cosine(&[1.0, 2.0], &[2.0, 4.0]) - 1.0).abs() < 1e-6);
        assert!(cosine(&[1.0, 0.0], &[0.0, 1.0]).abs() < 1e-6);
    }
}

#[cfg(test)]
mod voice_tests {
    #[test]
    fn reads_old_and_new_voice_files() {
        assert_eq!(super::parse_voice("[1.0,0.0]"), Some(vec![vec![1.0, 0.0]]));
        assert_eq!(super::parse_voice("[[1.0],[0.5]]"), Some(vec![vec![1.0], vec![0.5]]));
        assert_eq!(super::parse_voice("nope"), None);
    }
}
