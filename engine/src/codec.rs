//! G.711 µ-law.

pub fn linear_to_ulaw(s: i16) -> u8 {
    const BIAS: i32 = 0x84;
    let mut x = s as i32;
    let sign = if x < 0 {
        x = -x;
        0x80
    } else {
        0
    };
    x = (x + BIAS).min(32635 + BIAS);
    let mut exp = 7;
    while exp > 0 && x & (0x4000 >> (7 - exp)) == 0 {
        exp -= 1;
    }
    let mant = (x >> (exp + 3)) & 0x0F;
    !(sign | (exp << 4) | mant) as u8
}

pub fn ulaw_to_linear(u: u8) -> i16 {
    let u = !u;
    let sign = u & 0x80;
    let exp = ((u >> 4) & 0x07) as i32;
    let mant = (u & 0x0F) as i32;
    let x = (((mant << 3) + 0x84) << exp) - 0x84;
    (if sign != 0 { -x } else { x }) as i16
}

use audio_codec::g722::{G722Decoder, G722Encoder};
use audio_codec::opus::{OpusDecoder, OpusEncoder};
use audio_codec::{Decoder, Encoder};

/// The Opus payload type we offer.
pub const OPUS_PT: u8 = 111;

/// What goes over the wire: G.711 µ-law (8 kHz), G.722 (16 kHz) or Opus (our voice at 24 kHz), in
/// 20 ms frames. Internally the engine always listens at 16 kHz.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Wire {
    Pcmu,
    G722,
    Opus(u8), // the payload type the phone's answer uses
}

impl Wire {
    /// The codec the phone picked: the first payload type on the answer's `m=audio` line.
    pub fn from_answer(sdp: &str) -> Wire {
        let first = sdp.lines().find(|l| l.starts_with("m=audio")).and_then(|l| l.split_whitespace().nth(3)).unwrap_or("");
        if first == "9" {
            return Wire::G722;
        }
        let map = format!("a=rtpmap:{first} opus/");
        match first.parse() {
            Ok(pt) if sdp.lines().any(|l| l.to_ascii_lowercase().starts_with(&map)) => Wire::Opus(pt),
            _ => Wire::Pcmu,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Wire::Pcmu => "PCMU (8 kHz)",
            Wire::G722 => "G.722 (16 kHz)",
            Wire::Opus(_) => "Opus (24 kHz)",
        }
    }

    /// The sample rate of the queued audio.
    pub fn rate(self) -> u32 {
        match self {
            Wire::Pcmu => 8000,
            Wire::G722 => 16000,
            Wire::Opus(_) => 24000,
        }
    }

    pub fn payload_type(self) -> u8 {
        match self {
            Wire::Pcmu => 0,
            Wire::G722 => 9,
            Wire::Opus(pt) => pt,
        }
    }

    /// (RTP clock, channels) as SDP names them: G.722 says 8000 and Opus 48000/2 whatever we encode.
    pub fn rtp(self) -> (u32, u8) {
        match self {
            Wire::Opus(_) => (48000, 2),
            _ => (8000, 1),
        }
    }

    /// Bytes in one queued 20 ms frame: µ-law bytes for PCMU, 16-bit PCM for the others (which the
    /// sender encodes, so one encoder runs for the whole call and the phone's decoder never loses sync).
    pub fn frame_bytes(self) -> usize {
        match self {
            Wire::Pcmu => 160,
            _ => self.rate() as usize / 50 * 2,
        }
    }

    /// The byte that pads a queued frame with silence.
    pub fn pad(self) -> u8 {
        if self == Wire::Pcmu { 0xFF } else { 0 }
    }

    /// A queued frame of silence, for when nothing is queued.
    pub fn silence(self) -> Vec<u8> {
        vec![self.pad(); self.frame_bytes()]
    }
}

/// Mono samples -> 16-bit little-endian PCM bytes, padded with silence to whole frames of `frame` bytes.
pub fn pcm16_frames(pcm: &[f32], frame: usize) -> Vec<u8> {
    let mut b: Vec<u8> = pcm.iter().flat_map(|&x| ((x.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect();
    b.resize(b.len().div_ceil(frame) * frame, 0);
    b
}

/// The outbound G.722 or Opus encoder of one call; it keeps its state across frames.
pub struct PcmTx(Box<dyn Encoder>);

impl PcmTx {
    /// None for PCMU, which is queued ready to send.
    pub fn new(wire: Wire) -> Option<Self> {
        match wire {
            Wire::Pcmu => None,
            Wire::G722 => Some(Self(Box::new(G722Encoder::new()))),
            Wire::Opus(_) => Some(Self(Box::new(OpusEncoder::new(wire.rate(), 1)))),
        }
    }

    /// One queued PCM frame -> wire bytes.
    pub fn encode(&mut self, pcm_le: &[u8]) -> Vec<u8> {
        let s: Vec<i16> = pcm_le.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
        let mut out = vec![0u8; 1275]; // the largest Opus packet
        let n = self.0.encode_into(&s, &mut out).unwrap_or(0);
        out.truncate(n);
        out
    }
}

/// Wire bytes -> 16 kHz f32, stateful (the inbound stream of one call).
pub struct WireDecoder {
    wire: Wire,
    g722: G722Decoder,
    opus: [OpusDecoder; 2], // mono and stereo: opus-rs garbles a packet whose channel count is not its own
    up: crate::speech::Upsampler,
}

impl WireDecoder {
    pub fn new(wire: Wire) -> Self {
        Self { wire, g722: G722Decoder::new(), opus: [OpusDecoder::new(16000, 1), OpusDecoder::new(16000, 2)], up: Default::default() }
    }

    /// `pt` is the packet's payload type when known: it wins over the negotiated codec, and
    /// anything that is not one of our codecs (e.g. DTMF events) is skipped.
    pub fn decode(&mut self, data: &[u8], pt: Option<u8>) -> Vec<f32> {
        let wire = match pt {
            Some(9) => Wire::G722,
            None => self.wire,
            Some(0) => Wire::Pcmu,
            Some(p) if p == OPUS_PT || p == self.wire.payload_type() => Wire::Opus(p),
            Some(_) => return Vec::new(),
        };
        let (mut pcm, n) = match wire {
            Wire::Pcmu => return self.up.push(&crate::speech::ulaw_to_f32(data)),
            Wire::G722 => {
                let mut pcm = vec![0i16; data.len() * 2 + 2];
                let n = self.g722.decode_into(data, &mut pcm).unwrap_or(0);
                (pcm, n)
            }
            Wire::Opus(_) => {
                let stereo = data.first().is_some_and(|b| b & 4 != 0); // the packet's own header bit
                let mut pcm = vec![0i16; 3840]; // 120 ms, the longest Opus packet, in stereo
                let mut n = self.opus[stereo as usize].decode_into(data, &mut pcm).unwrap_or(0);
                if stereo {
                    n /= 2;
                    for i in 0..n {
                        pcm[i] = ((pcm[2 * i] as i32 + pcm[2 * i + 1] as i32) / 2) as i16;
                    }
                }
                (pcm, n)
            }
        };
        pcm.truncate(n);
        pcm.iter().map(|&s| s as f32 / 32768.0).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn answer_picks_first_codec() {
        assert_eq!(Wire::from_answer("v=0\r\nm=audio 7078 RTP/SAVP 9 0 101\r\n"), Wire::G722);
        assert_eq!(Wire::from_answer("m=audio 7078 RTP/SAVP 0 9\r\n"), Wire::Pcmu);
        assert_eq!(Wire::from_answer("nothing"), Wire::Pcmu);
    }
    #[test]
    fn answer_picks_opus_by_name() {
        let sdp = "m=audio 7078 RTP/SAVP 96 9 0\r\na=rtpmap:96 opus/48000/2\r\n";
        assert_eq!(Wire::from_answer(sdp), Wire::Opus(96));
        assert_eq!(Wire::from_answer("m=audio 7078 RTP/SAVP 96\r\n"), Wire::Pcmu);
    }
    #[test]
    fn opus_roundtrip_keeps_what_g722_cannot() {
        let (w, tone) = (Wire::Opus(OPUS_PT), |f: f32, i: usize| (i as f32 * 2.0 * std::f32::consts::PI * f / 24000.0).sin());
        let pcm: Vec<f32> = (0..24000).map(|i| 0.3 * tone(1000.0, i) + 0.2 * tone(10000.0, i)).collect();
        let mut tx = PcmTx::new(w).unwrap();
        let packets: Vec<Vec<u8>> = pcm16_frames(&pcm, w.frame_bytes()).chunks(w.frame_bytes()).map(|f| tx.encode(f)).collect();
        assert_eq!(packets.len(), 50);
        // at 24 kHz, to see the top of the band; the call itself listens at 16 kHz
        let mut d = OpusDecoder::new(24000, 1);
        let mut back = Vec::new();
        for p in &packets {
            let mut out = vec![0i16; 2880];
            let n = d.decode_into(p, &mut out).unwrap();
            back.extend(out[..n].iter().map(|&s| s as f32 / 32768.0));
        }
        assert_eq!(back.len(), 24000);
        let amp = |x: &[f32], f: f32| {
            let (s, c) = x[12000..].iter().enumerate().fold((0.0, 0.0), |(s, c), (i, v)| {
                let a = i as f32 * 2.0 * std::f32::consts::PI * f / 24000.0;
                (s + v * a.sin(), c + v * a.cos())
            });
            (s as f32).hypot(c) * 2.0 / 12000.0
        };
        assert!((amp(&back, 1000.0) - 0.3).abs() < 0.08, "1 kHz {}", amp(&back, 1000.0));
        assert!((amp(&back, 10000.0) - 0.2).abs() < 0.1, "10 kHz {}", amp(&back, 10000.0));
        // a phone may send either channel count
        for channels in [1, 2] {
            let mut tx = OpusEncoder::new(24000, channels);
            let mut d = WireDecoder::new(w);
            let mut heard = Vec::new();
            for f in pcm.chunks(480) {
                let s: Vec<i16> = f.iter().flat_map(|&v| std::iter::repeat_n((v * 32767.0) as i16, channels as usize)).collect();
                let mut p = vec![0u8; 1275];
                let n = tx.encode_into(&s, &mut p).unwrap();
                heard.extend(d.decode(&p[..n], Some(OPUS_PT)));
            }
            assert_eq!(heard.len(), 16000);
            let rms = (heard[8000..].iter().map(|v| v * v).sum::<f32>() / 8000.0).sqrt();
            assert!((0.15..0.3).contains(&rms), "{channels} channels, rms {rms}");
        }
    }
    #[test]
    fn g722_roundtrip_keeps_a_tone() {
        // 1 kHz + 6 kHz: the 6 kHz only exists at 16 kHz, so it proves the wide band survives
        let tone = |f: f32, i: usize| (i as f32 * 2.0 * std::f32::consts::PI * f / 16000.0).sin();
        let pcm: Vec<f32> = (0..16000).map(|i| 0.3 * tone(1000.0, i) + 0.2 * tone(6000.0, i)).collect();
        let mut tx = PcmTx::new(Wire::G722).unwrap();
        let bytes: Vec<u8> = pcm16_frames(&pcm, 640).chunks(640).flat_map(|f| tx.encode(f)).collect();
        assert_eq!(bytes.len(), 8000);
        let mut d = WireDecoder::new(Wire::G722);
        let back: Vec<f32> = bytes.chunks(160).flat_map(|c| d.decode(c, None)).collect();
        assert_eq!(back.len(), 16000);
        let rms = |x: &[f32]| (x[8000..].iter().map(|v| v * v).sum::<f32>() / 8000.0).sqrt();
        assert!((rms(&back) / rms(&pcm) - 1.0).abs() < 0.25, "{} vs {}", rms(&back), rms(&pcm));
    }
    #[test]
    fn idle_silence_after_speech_stays_quiet() {
        // the same encoder keeps running through the gap, so the decoder stays in sync and the tail is quiet
        let tone: Vec<f32> = (0..16000).map(|i| 0.3 * (i as f32 * 2.0 * std::f32::consts::PI * 700.0 / 16000.0).sin()).collect();
        let mut tx = PcmTx::new(Wire::G722).unwrap();
        let mut bytes: Vec<u8> = pcm16_frames(&tone, 640).chunks(640).flat_map(|f| tx.encode(f)).collect();
        for _ in 0..100 {
            bytes.extend(tx.encode(&Wire::G722.silence()));
        }
        let mut d = WireDecoder::new(Wire::G722);
        let back: Vec<f32> = bytes.chunks(160).flat_map(|c| d.decode(c, None)).collect();
        let tail = &back[back.len() - 16000..]; // the last second of silence
        let rms = (tail.iter().map(|v| v * v).sum::<f32>() / tail.len() as f32).sqrt();
        assert!(rms < 0.001, "idle tail rms {rms}");
    }
    #[test]
    fn roundtrip_is_close() {
        for s in [-30000i16, -1000, -10, 0, 10, 1000, 30000] {
            let back = ulaw_to_linear(linear_to_ulaw(s));
            assert!((back as i32 - s as i32).abs() <= (s as i32).abs() / 16 + 8, "{s} -> {back}");
        }
    }
}
