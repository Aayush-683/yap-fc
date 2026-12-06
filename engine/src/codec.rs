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
use audio_codec::{Decoder, Encoder};

/// What goes over the wire: G.711 µ-law (8 kHz) or G.722 (16 kHz wideband). Both use 160-byte
/// frames every 20 ms and an 8000 Hz RTP clock; internally the engine always listens at 16 kHz.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Wire {
    Pcmu,
    G722,
}

impl Wire {
    /// The codec the phone picked: the first payload type on the answer's `m=audio` line.
    pub fn from_answer(sdp: &str) -> Wire {
        let first = sdp.lines().find(|l| l.starts_with("m=audio")).and_then(|l| l.split_whitespace().nth(3));
        if first == Some("9") { Wire::G722 } else { Wire::Pcmu }
    }

    pub fn name(self) -> &'static str {
        match self {
            Wire::Pcmu => "PCMU (8 kHz)",
            Wire::G722 => "G.722 (16 kHz)",
        }
    }

    /// Bytes in one queued 20 ms frame: µ-law bytes for PCMU, 16-bit PCM for G.722 (which the
    /// sender encodes, so one encoder runs for the whole call and the phone's decoder never loses sync).
    pub fn frame_bytes(self) -> usize {
        match self {
            Wire::Pcmu => 160,
            Wire::G722 => 640,
        }
    }

    /// A queued frame of silence, for when nothing is queued.
    pub fn silence(self) -> Vec<u8> {
        match self {
            Wire::Pcmu => vec![0xFF; 160],
            Wire::G722 => vec![0; 640],
        }
    }
}

/// 16 kHz mono samples -> 16-bit little-endian PCM bytes, padded with silence to whole 20 ms frames.
pub fn pcm16_frames(pcm16k: &[f32]) -> Vec<u8> {
    let mut b: Vec<u8> = pcm16k.iter().flat_map(|&x| ((x.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect();
    b.resize(b.len().div_ceil(640) * 640, 0);
    b
}

/// The outbound G.722 encoder of one call; it keeps its state across frames.
pub struct G722Tx(G722Encoder);

impl G722Tx {
    pub fn new() -> Self {
        Self(G722Encoder::new())
    }

    /// One queued PCM frame -> G.722 bytes.
    pub fn encode(&mut self, pcm_le: &[u8]) -> Vec<u8> {
        let s: Vec<i16> = pcm_le.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
        let mut out = vec![0u8; s.len() / 2 + 1];
        let n = self.0.encode_into(&s, &mut out).unwrap_or(0);
        out.truncate(n);
        out
    }
}

/// Wire bytes -> 16 kHz f32, stateful (the inbound stream of one call).
pub struct WireDecoder {
    wire: Wire,
    g722: G722Decoder,
    up: crate::speech::Upsampler,
}

impl WireDecoder {
    pub fn new(wire: Wire) -> Self {
        Self { wire, g722: G722Decoder::new(), up: Default::default() }
    }

    /// `pt` is the packet's payload type when known: it wins over the negotiated codec, and
    /// anything that is neither G.722 nor PCMU (e.g. DTMF events) is skipped.
    pub fn decode(&mut self, data: &[u8], pt: Option<u8>) -> Vec<f32> {
        let wire = match pt {
            Some(9) => Wire::G722,
            None => self.wire,
            Some(0) => Wire::Pcmu,
            Some(_) => return Vec::new(),
        };
        match wire {
            Wire::Pcmu => self.up.push(&crate::speech::ulaw_to_f32(data)),
            Wire::G722 => {
                let mut pcm = vec![0i16; data.len() * 2 + 2];
                let n = self.g722.decode_into(data, &mut pcm).unwrap_or(0);
                pcm[..n].iter().map(|&s| s as f32 / 32768.0).collect()
            }
        }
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
    fn g722_roundtrip_keeps_a_tone() {
        // 1 kHz + 6 kHz: the 6 kHz only exists at 16 kHz, so it proves the wide band survives
        let tone = |f: f32, i: usize| (i as f32 * 2.0 * std::f32::consts::PI * f / 16000.0).sin();
        let pcm: Vec<f32> = (0..16000).map(|i| 0.3 * tone(1000.0, i) + 0.2 * tone(6000.0, i)).collect();
        let mut tx = G722Tx::new();
        let bytes: Vec<u8> = pcm16_frames(&pcm).chunks(640).flat_map(|f| tx.encode(f)).collect();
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
        let mut tx = G722Tx::new();
        let mut bytes: Vec<u8> = pcm16_frames(&tone).chunks(640).flat_map(|f| tx.encode(f)).collect();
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
