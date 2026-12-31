//! One phone call: SIP (rsipstack) + SDES-SRTP media (rustrtc) + half-duplex turn taking.
use crate::codec::{pcm16_frames, PcmTx, Wire, WireDecoder, OPUS_PT};
use crate::speech::{f32_to_ulaw, new_vad, resample, Models, Stt, Tts};
use anyhow::{anyhow, Result};
use bytes::Bytes;
use rsipstack::dialog::authenticate::Credential;
use rsipstack::dialog::invite_dialog::InviteDialog;
use rsipstack::dialog::dialog::DialogState;
use rsipstack::dialog::dialog_layer::DialogLayer;
use rsipstack::dialog::invitation::InviteOption;
use rsipstack::sip as rsip;
use rsipstack::sip::prelude::HeadersExt;
use rsipstack::transaction::TransactionReceiver;
use rsipstack::transport::{udp::UdpConnection, SipAddr, TlsConfig, TransportLayer};
use rsipstack::EndpointBuilder;
use rustrtc::config::{AudioCapability, Keying, MediaCapabilities};
use rustrtc::media::{sample_track, AudioFrame, MediaKind, MediaSample, MediaStreamTrack};
use rustrtc::{PeerConnection, RtcConfiguration, RtpCodecParameters, SdpType, SessionDescription};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};

const RATE: u32 = 8000;
const TAIL_MUTE: Duration = Duration::from_millis(300);
const WAIT_FOR_SPEECH: Duration = Duration::from_secs(12);
const MAX_LISTEN: Duration = Duration::from_secs(180);
/// A long talker is cut at the next pause once this much speech is open; each chunk is transcribed while they keep talking.
const CHUNK_SAMPLES: usize = 12 * 16_000;
const MIN_PATIENCE_MS: f32 = 500.0; // quiet after a segment before we take it as their whole turn
const UNFINISHED_WAIT: Duration = Duration::from_millis(1500); // extra wait when the sentence trails off

/// True when the text ends mid-sentence: a trailing "...", comma or dash, or a word that never ends a sentence.
fn unfinished(text: &str) -> bool {
    let t = text.trim();
    if t.ends_with("...") || t.ends_with('…') || t.ends_with(',') || t.ends_with('-') {
        return true;
    }
    // only words that cannot end a sentence ("it", "you", "so", "that" can, so they are left out)
    const DANGLING: [&str; 32] = [
        "a", "an", "the", "in", "on", "at", "to", "of", "and", "or", "but", "if", "with", "for", "from", "i", "i'll", "i'm", "my",
        "because", "your", "as", "by", "into", "than", "um", "uh", "is", "are", "was", "until", "till",
    ];
    let last = t.trim_end_matches(|c: char| !c.is_alphanumeric() && c != '\'').rsplit(|c: char| c.is_whitespace()).next().unwrap_or("");
    let ended = t.ends_with('.') || t.ends_with('!') || t.ends_with('?');
    !ended && DANGLING.contains(&last.to_lowercase().as_str())
}

/// Under 0.8 s the voice check also passes my own laugh or sneeze, so such a cut-in needs a listed word or 3+ real ones.
fn cuts_in(text: &str) -> bool {
    const WORDS: &str = "stop wait hold hang pause no nope nah not don't yes yeah yep yup okay ok sure fine done enough quiet shut \
        cancel skip again repeat sorry actually but hey hello listen excuse claude what why how when where which who sec second \
        minute moment wrong correct right thanks thank bye go continue next back please ruko bas nahi haan";
    const NOISE: &str = "ha haha hah heh hehe hm hmm mm ah oh uh um huh";
    let t = text.to_lowercase();
    let words = t.split(|c: char| !c.is_alphabetic() && c != '\'').filter(|w| !w.is_empty());
    let has = |list: &str, w: &str| list.split_whitespace().any(|k| k == w);
    words.clone().any(|w| has(WORDS, w)) || words.filter(|w| !has(NOISE, w)).count() >= 3
}

const PICKUP_GRACE: Duration = Duration::from_millis(750); // after the phone answers, before our first word
const BARGE_WINDOWS: u32 = 12; // 12 x 32 ms of speech over our own voice = barge-in
// With a saved voice: this many loud windows of the last 12, not a consecutive run. The detector switches on
// ~150 ms into a sound, so counting only its windows never reaches a lone "stop". The voice check guards it.
const BARGE_LOUD_VERIFIED: usize = 8;
const BARGE_HIST: usize = 20; // keep ~640 ms so the start of their sentence is not lost
const BARGE_MIN_RMS: f32 = 0.008;
const BARGE_GRACE: Duration = Duration::from_millis(1000); // the first second of every line of ours cannot be barged into

// With an enrolled voice, talking over us only counts once it sounds like them: checked at 0.8 s of
// speech, again at 1.2 and 1.6 s. Short clips score low, hence a floor under the 0.4 used for full turns.
const BARGE_SPK_MIN: f32 = 0.25;
const BARGE_SPK_MIN_SHORT: f32 = 0.15; // under 0.8 s (a quick "stop"): others scored 0.11 at most
const BARGE_CHECK_FIRST: usize = 12_800;
const BARGE_CHECK_STEP: usize = 6_400;
const BARGE_CHECK_LAST: usize = 25_600;
const BARGE_GAP: u32 = 10; // this many quiet windows (~320 ms): they stopped, check what there is

/// Someone is talking over us, not yet known to be the user.
struct Candidate {
    audio: Vec<f32>,  // everything since they started, handed to `carry`
    voiced: Vec<f32>, // speech only, for the voice check
    quiet: u32,
    next: usize, // check once `voiced` is this long
    checked: usize, // `voiced` length at the last check: the same audio is never checked twice
    check: Option<std::sync::mpsc::Receiver<bool>>,
}

/// Detects the user talking while we are speaking.
struct Barge {
    vad: sherpa_onnx::VoiceActivityDetector,
    buf: Vec<f32>,
    hist: VecDeque<Vec<f32>>,
    run: u32,
    verify: bool,
    cand: Option<Candidate>,
    ending: bool, // under 1 s of our line left: a short "yeah" is an answer, not an interruption to filter
    early: Vec<f32>, // what they said while our line was still rendering: never triggers, never dropped
    heard: Vec<f32>, // everything the detector was fed, for the YAPFC_DUMP=1 recording
}

impl Barge {
    fn new(m: &Models, verify: bool) -> Result<Self> {
        Ok(Self { vad: new_vad(m)?, buf: Vec::new(), hist: VecDeque::new(), run: 0, verify, cand: None, ending: false, early: Vec::new(), heard: Vec::new() })
    }

    /// Takes one 512-sample window; returns the audio so far once the user has talked over us.
    fn push(&mut self, w: Vec<f32>, speech: bool, speaker: &Arc<Speech>) -> Option<Vec<f32>> {
        self.hist.push_back(w.clone());
        if self.hist.len() > BARGE_HIST {
            self.hist.pop_front();
        }
        let Some(c) = self.cand.as_mut() else {
            self.run = if speech { self.run + 1 } else { 0 };
            let n = BARGE_WINDOWS as usize;
            let loud = |w: &&Vec<f32>| (w.iter().map(|v| v * v).sum::<f32>() / 512.0).sqrt() > BARGE_MIN_RMS;
            let fire = if self.verify { speech && self.hist.iter().rev().take(n).filter(loud).count() >= BARGE_LOUD_VERIFIED } else { self.run >= BARGE_WINDOWS };
            if !fire {
                return None;
            }
            let audio: Vec<f32> = self.hist.iter().flatten().copied().collect();
            if !self.verify {
                return Some(audio);
            }
            let voiced = audio[audio.len().saturating_sub(512 * n)..].to_vec();
            self.cand = Some(Candidate { audio, voiced, quiet: 0, next: BARGE_CHECK_FIRST, checked: 0, check: None });
            return None;
        };
        c.audio.extend_from_slice(&w);
        if speech {
            c.voiced.extend_from_slice(&w);
            c.quiet = 0;
        } else {
            c.quiet += 1;
        }
        let verdict = c.check.as_ref().and_then(|r| r.try_recv().ok());
        match verdict {
            Some(true) => return self.cand.take().map(|c| c.audio),
            // not them (or not yet sure): wait for more speech, then give up on this stretch
            Some(false) => {
                c.check = None;
                if c.checked >= c.next {
                    if c.next >= BARGE_CHECK_LAST {
                        (self.cand, self.run) = (None, 0);
                        self.hist.clear(); // or the same loud windows fire again at once
                        return None;
                    }
                    c.next += BARGE_CHECK_STEP;
                }
            }
            None => {}
        }
        if c.check.is_none() && c.quiet >= BARGE_GAP && c.voiced.len() == c.checked {
            (self.cand, self.run) = (None, 0);
            self.hist.clear();
            return None;
        }
        if c.check.is_none() && c.voiced.len() > c.checked && (c.voiced.len() >= c.next || c.quiet == BARGE_GAP / 2 || c.quiet >= BARGE_GAP) {
            c.checked = c.voiced.len();
            let (tx, rx) = std::sync::mpsc::channel();
            let (sp, audio, said, ending) = (speaker.clone(), c.voiced.clone(), c.audio.clone(), self.ending);
            let min = if audio.len() < BARGE_CHECK_FIRST { BARGE_SPK_MIN_SHORT } else { BARGE_SPK_MIN };
            // off the audio loop: the model is slow and the STT may be holding the lock
            tokio::task::spawn_blocking(move || {
                let stt = sp.stt.lock().unwrap();
                let mut ok = stt.is_primary(&audio, min);
                if ok && !ending && audio.len() < BARGE_CHECK_FIRST {
                    let text = stt.transcribe_as(&said, true);
                    ok = cuts_in(&text);
                    info!("short cut-in {text:?}: {}", if ok { "stopping" } else { "ignored" });
                }
                tx.send(ok)
            });
            c.check = Some(rx);
        }
        None
    }
}

#[derive(Clone)]
pub struct SipConfig {
    pub user: String,
    pub pass: String,
    pub domain: String,
    /// Address to dial; defaults to the account's own address (rings the phone logged into it).
    pub callee: Option<String>,
    pub display_name: String,
    /// Offer wideband G.722 (16 kHz) ahead of G.711; the phone must support it and have it enabled.
    pub wide: bool,
}

/// A line rendered ahead of time, one slot per sentence: raw samples and their sample rate.
pub type Rendered = Vec<Option<(Vec<f32>, u32)>>;

/// Renders `text` sentence by sentence (what `say` would do), so a call can speak the moment it is answered.
pub async fn prerender(speech: Arc<Speech>, text: String) -> Option<Rendered> {
    tokio::task::spawn_blocking(move || {
        split_sentences(&text).iter().map(|s| speech.tts.lock().unwrap().speak(s).ok()).collect::<Option<Vec<_>>>().map(|v| v.into_iter().map(Some).collect())
    })
    .await
    .ok()
    .flatten()
}

pub struct Speech {
    pub stt: Mutex<Stt>,
    pub tts: Mutex<Tts>,
    pub models: Models,
}

pub struct Call {
    pc: PeerConnection,
    dialog: InviteDialog,
    token: CancellationToken,
    out: Arc<Mutex<VecDeque<Vec<u8>>>>,
    muted: Arc<AtomicBool>,
    ended: Arc<AtomicBool>,
    voice: Arc<AtomicU64>, // when (ms) the user's voice was last loud on the line
    inbound: UnboundedReceiver<Vec<f32>>, // 16 kHz, decoded from whatever the wire carries
    /// The codec the phone agreed to.
    pub wire: Wire,
    /// How SIP signalling traveled, and whether we fell back to plain UDP because secure SIP was blocked.
    pub via: SipVia,
    pub udp_fallback: bool,
    /// The local address this call used, to tell one network from another.
    pub local_ip: String,
    speech: Arc<Speech>,
    /// True when the last `say` was cut off by the user talking over it.
    pub interrupted: bool,
    /// Set by a cut-in that passed the voice check: the next `listen` trusts that turn.
    trusted: bool,
    /// Lines play to the end, whatever is heard (voice enrollment).
    pub no_barge: bool,
    /// True when the user spoke while nobody was listening (the agent was thinking); that audio is in `carry`.
    pub spoke_in_gap: bool,
    /// True when the last `listen` ended on what looks like an unfinished sentence.
    pub unfinished: bool,
    /// 16 kHz audio of what the user said while interrupting; `listen` starts from it.
    carry: Vec<f32>,
    /// Mic audio taken by `watch` while the agent works, until the user pauses.
    watch_buf: Vec<f32>,
    watch_since: u64, // voice at or before this time was already handed over
    /// The opening line, already rendered while the phone rang; `say` uses it when the text matches.
    pre: Option<(String, Rendered)>,
    _timers: crate::perf::FastTimers, // 1 ms timers for the 20 ms audio pacing, released on drop
}

/// How SIP signalling travels. Audio is always UDP; only ring/answer/hang-up uses this.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum SipVia {
    Tls,
    Tcp,
    Udp,
}

/// The system's trusted CA certificates as PEM, minus any rustls would reject (one bad entry
/// would fail the whole TLS handshake setup).
fn system_roots() -> Vec<u8> {
    use base64::Engine;
    let mut pem = String::new();
    for der in rustls_native_certs::load_native_certs().certs {
        if rustls::RootCertStore::empty().add(der.clone()).is_err() {
            continue;
        }
        pem.push_str("-----BEGIN CERTIFICATE-----\n");
        for line in base64::engine::general_purpose::STANDARD.encode(der.as_ref()).as_bytes().chunks(64) {
            pem.push_str(std::str::from_utf8(line).unwrap_or_default());
            pem.push('\n');
        }
        pem.push_str("-----END CERTIFICATE-----\n");
    }
    pem.into_bytes()
}

/// True when the SIP server's TLS port answers at all (some networks block it).
async fn tls_port_open(domain: &str) -> bool {
    matches!(tokio::time::timeout(Duration::from_secs(4), tokio::net::TcpStream::connect((domain, 5061))).await, Ok(Ok(_)))
}

impl Call {
    /// Dials and returns once the phone answers. SIP goes over TLS when the network allows it
    /// (a public Wi-Fi can swallow the UDP answer and leave the call silent), else over UDP.
    /// `YAPFC_SIP_TRANSPORT` = tls | tcp | udp forces one.
    pub async fn dial(cfg: &SipConfig, speech: Arc<Speech>) -> Result<Call> {
        let order = match std::env::var("YAPFC_SIP_TRANSPORT").as_deref() {
            Ok("udp") => vec![SipVia::Udp],
            Ok("tcp") => vec![SipVia::Tcp],
            Ok("tls") => vec![SipVia::Tls],
            _ if tls_port_open(&cfg.domain).await => vec![SipVia::Tls, SipVia::Udp],
            _ => {
                info!("sip: {}:5061 is not reachable, using UDP", cfg.domain);
                vec![SipVia::Udp]
            }
        };
        let wanted_tls = order.first() == Some(&SipVia::Tls) || (order == [SipVia::Udp] && std::env::var("YAPFC_SIP_TRANSPORT").is_err());
        let mut tries = order.into_iter().peekable();
        loop {
            let via = tries.next().unwrap_or(SipVia::Udp);
            match Self::dial_over(cfg, speech.clone(), via).await {
                Ok(mut call) => {
                    call.udp_fallback = via == SipVia::Udp && wanted_tls;
                    return Ok(call);
                }
                // a ringing phone that nobody picked up, or a refusal, must not ring a second time
                Err(e) if tries.peek().is_some() && !e.to_string().contains("no answer") && !e.to_string().contains("rejected") => {
                    warn!("sip over {via:?} failed ({e}), trying {:?}", tries.peek().unwrap());
                }
                Err(e) => return Err(e),
            }
        }
    }

    async fn dial_over(cfg: &SipConfig, speech: Arc<Speech>, via: SipVia) -> Result<Call> {
        info!("sip transport: {via:?}");
        // the interface the OS routes to the internet (skips VMware/Hyper-V adapters)
        let local_ip = {
            let s = std::net::UdpSocket::bind("0.0.0.0:0")?;
            s.connect("8.8.8.8:53")?;
            s.local_addr()?.ip()
        };
        let token = CancellationToken::new();
        let tl = TransportLayer::new(token.clone());
        let conn =
            UdpConnection::create_connection(format!("{local_ip}:0").parse()?, None, Some(token.child_token())).await?;
        tl.add_transport(conn.into());
        if via == SipVia::Tls {
            let _ = rustls::crypto::ring::default_provider().install_default();
            tl.set_tls_config(TlsConfig { ca_certs: Some(system_roots()), ..Default::default() });
        }
        let endpoint = EndpointBuilder::new().with_cancel_token(token.clone()).with_transport_layer(tl).build();
        let incoming = endpoint.incoming_transactions()?;
        let dl = Arc::new(DialogLayer::new(endpoint.inner.clone()));
        let (state_tx, mut state_rx) = dl.new_dialog_state_channel();
        let sip_addr = endpoint.get_addrs().first().ok_or(anyhow!("no sip addr"))?.clone();
        tokio::spawn(async move { endpoint.serve().await });
        tokio::spawn(serve_incoming(dl.clone(), incoming));

        let ended = Arc::new(AtomicBool::new(false));
        let ringing = Arc::new(AtomicBool::new(false));
        let (ended2, ringing2) = (ended.clone(), ringing.clone());
        tokio::spawn(async move {
            while let Some(s) = state_rx.recv().await {
                match s {
                    DialogState::Early(..) => ringing2.store(true, SeqCst),
                    DialogState::Terminated(..) => ended2.store(true, SeqCst),
                    _ => {}
                }
            }
        });

        let mut rtc = RtcConfiguration::sip();
        rtc.keying = Keying::Sdes; // Linphone iOS requires SRTP
        rtc.bind_ips = vec![local_ip];
        let mut caps = MediaCapabilities::default();
        caps.audio = vec![AudioCapability {
            payload_type: 0,
            codec_name: "PCMU".into(),
            clock_rate: RATE,
            channels: 1,
            ..Default::default()
        }];
        if cfg.wide {
            // G.722's RTP clock is 8000 even though it samples at 16 kHz (RFC 3551)
            caps.audio.insert(0, AudioCapability { payload_type: 9, codec_name: "G722".into(), clock_rate: 8000, channels: 1, ..Default::default() });
            // Opus first. SDP always says 48000/2; the fmtp asks the phone for mono
            let fmtp = Some("maxplaybackrate=24000;sprop-maxcapturerate=24000;stereo=0;sprop-stereo=0".into());
            caps.audio.insert(0, AudioCapability { payload_type: OPUS_PT, fmtp, ..Default::default() });
        }
        rtc.media_capabilities = Some(caps);
        let pc = PeerConnection::new(rtc);
        let (source, track, _) = sample_track(MediaKind::Audio, 64);
        pc.add_track(
            track,
            RtpCodecParameters { payload_type: 0, name: "PCMU".into(), clock_rate: RATE, channels: 1 },
        )?;
        let offer = pc.create_offer().await?;
        pc.set_local_description(offer)?;
        pc.wait_for_gathering_complete().await;
        let offer_sdp = pc.local_description().ok_or(anyhow!("no local sdp"))?.to_sdp_string();

        let own = format!("sip:{}@{}", cfg.user, cfg.domain);
        let callee = cfg.callee.clone().unwrap_or_else(|| own.clone());
        let contact = rsip::Uri {
            scheme: Some(rsip::Scheme::Sip),
            auth: Some(rsip::Auth { user: cfg.user.clone(), password: None }),
            host_with_port: sip_addr.addr.into(),
            params: vec![],
            headers: vec![],
        };
        // TLS and TCP connect to the server on demand; UDP uses the listener above
        let destination = match via {
            SipVia::Udp => None,
            SipVia::Tls => Some(SipAddr { r#type: Some(rsip::Transport::Tls), addr: rsip::HostWithPort::try_from(format!("{}:5061", cfg.domain).as_str())? }),
            SipVia::Tcp => Some(SipAddr { r#type: Some(rsip::Transport::Tcp), addr: rsip::HostWithPort::try_from(format!("{}:5060", cfg.domain).as_str())? }),
        };
        let opt = InviteOption {
            destination,
            callee: callee.try_into()?,
            caller: own.try_into()?,
            caller_display_name: Some(cfg.display_name.clone()),
            contact,
            credential: Some(Credential {
                username: cfg.user.clone(),
                password: cfg.pass.clone(),
                realm: None,
                auth_username: None,
            }),
            offer: Some(offer_sdp.into_bytes()),
            ..Default::default()
        };
        // the dialog ended while the call was still being set up: the phone picked up and the server hung
        // up again because our side never saw the answer (a network that drops the reply)
        let ended3 = ended.clone();
        let dropped = async move {
            while !ended3.load(SeqCst) {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            tokio::time::sleep(Duration::from_secs(2)).await; // a plain refusal arrives as a response first
        };
        let invited = tokio::select! {
            r = tokio::time::timeout(Duration::from_secs(60), dl.do_invite(opt, state_tx)) => r.ok(),
            _ = dropped => {
                token.cancel();
                return Err(anyhow!("network: the phone connected but the call never reached this computer, so this network is dropping call setup (public or guest Wi-Fi often does)"));
            }
        };
        let (dialog, resp) = invited.ok_or_else(|| {
            token.cancel();
            if ringing.load(SeqCst) {
                anyhow!("no answer (the phone rang. If the user says they picked up and heard nothing, this network is dropping call setup)")
            } else {
                anyhow!("no answer")
            }
        })??;
        let resp = resp.ok_or_else(|| {
            token.cancel();
            anyhow!("no response")
        })?;
        if resp.status_code != rsip::StatusCode::OK {
            token.cancel();
            return Err(anyhow!("call rejected: {}", resp.status_code));
        }
        let answer = String::from_utf8_lossy(resp.body()).to_string();
        let wire = Wire::from_answer(&answer);
        info!("call audio: {}{}", wire.name(), if cfg.wide && wire == Wire::Pcmu { " (the phone took neither Opus nor G.722)" } else { "" });
        pc.set_remote_description(SessionDescription::parse(SdpType::Answer, &answer)?).await?;
        // rustrtc keeps the sender's own codec name when the answer lists it, so with "9 0" it would
        // keep stamping PCMU on G.722 bytes: pin the payload type to the codec we actually send
        let (pt, (clock, channels)) = (wire.payload_type(), wire.rtp());
        let name = match wire { Wire::Pcmu => "PCMU", Wire::G722 => "G722", Wire::Opus(_) => "opus" };
        if let Some(s) = pc.get_transceivers().into_iter().find(|t| t.kind() == rustrtc::MediaKind::Audio).and_then(|t| t.sender()) {
            s.set_params(RtpCodecParameters { payload_type: pt, name: name.into(), clock_rate: clock, channels });
        }

        // outbound: one frame per 20 ms from the queue, silence when empty (keeps RTP alive)
        let out: Arc<Mutex<VecDeque<Vec<u8>>>> = Default::default();
        let (out2, tok2) = (out.clone(), token.clone());
        let idle = wire.silence();
        let mut tx = PcmTx::new(wire);
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_millis(20));
            // a stalled tick is caught up with a burst, never skipped: a gap in the stream is what
            // the phone hears as the voice cutting out
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Burst);
            let (started, mut n, mut worst) = (Instant::now(), 0u64, 0i64);
            let mut ts: u32 = 0;
            let mut tap: Option<Vec<f32>> = (std::env::var("YAPFC_DUMP").as_deref() == Ok("1")).then(Vec::new); // debug: what we really send
            loop {
                tokio::select! { _ = tick.tick() => {}, _ = tok2.cancelled() => break }
                let late = started.elapsed().as_millis() as i64 - n as i64 * 20;
                n += 1;
                if late > 60 && late > worst {
                    worst = late;
                    warn!("audio sender {late} ms late (the voice can break up)");
                }
                let mut data = out2.lock().unwrap().pop_front().unwrap_or_else(|| idle.clone());
                if let Some(t) = tap.as_mut() {
                    if wire != Wire::Pcmu {
                        t.extend(data.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0));
                    } else {
                        t.extend(data.iter().map(|&b| crate::codec::ulaw_to_linear(b) as f32 / 32768.0));
                    }
                }
                if let Some(t) = tx.as_mut() {
                    data = t.encode(&data);
                }
                let f = AudioFrame { rtp_timestamp: ts, clock_rate: clock, data: Bytes::from(data), ..Default::default() };
                if source.send_audio(f).is_err() {
                    break;
                }
                ts = ts.wrapping_add(clock / 50); // 20 ms of the RTP clock
            }
            if let Some(t) = tap.filter(|t| !t.is_empty()) {
                dump_wav(&t, wire.rate(), "out");
            }
        });

        // inbound: forward frames unless we are talking (half-duplex, avoids hearing ourselves)
        let rx_track = pc
            .get_transceivers()
            .into_iter()
            .find(|t| t.kind() == rustrtc::MediaKind::Audio)
            .and_then(|t| t.receiver())
            .ok_or(anyhow!("no receiver"))?
            .track();
        let (tx, inbound) = tokio::sync::mpsc::unbounded_channel();
        let muted = Arc::new(AtomicBool::new(false));
        let voice = Arc::new(AtomicU64::new(0));
        let (muted2, ended3, tok3, voice2) = (muted.clone(), ended.clone(), token.clone(), voice.clone());
        tokio::spawn(async move {
            let mut dec = WireDecoder::new(wire); // decode every frame, even muted ones, to keep its state
            loop {
                tokio::select! {
                    r = rx_track.recv() => match r {
                        Ok(MediaSample::Audio(f)) => {
                            let pcm = dec.decode(&f.data, f.payload_type);
                            if (pcm.iter().map(|v| v * v).sum::<f32>() / pcm.len().max(1) as f32).sqrt() > 0.02 {
                                voice2.store(now_ms(), SeqCst);
                            }
                            if !muted2.load(SeqCst) && tx.send(pcm).is_err() { break; }
                        }
                        Ok(_) => {}
                        Err(_) => { ended3.store(true, SeqCst); break; }
                    },
                    _ = tok3.cancelled() => break,
                }
            }
        });

        let mut call = Call { pc, dialog, token, out, muted, ended, voice, inbound, wire, via, udp_fallback: false, local_ip: local_ip.to_string(), speech, interrupted: false, trusted: false, no_barge: false, spoke_in_gap: false, unfinished: false, carry: Vec::new(), watch_buf: Vec::new(), watch_since: 0, pre: None, _timers: crate::perf::fast_timers() };
        // pickup grace: the user is still putting the phone to their ear, so what the mic hears now (rustling,
        // "hello?") is not for us. Speak and listen only after it, and throw it away so it cannot barge in.
        tokio::time::sleep(PICKUP_GRACE).await;
        while call.inbound.try_recv().is_ok() {}
        call.voice.store(0, SeqCst);
        Ok(call)
    }

    pub fn set_pre(&mut self, text: &str, r: Rendered) {
        self.pre = Some((text.to_string(), r));
    }

    pub fn is_ended(&self) -> bool {
        self.ended.load(SeqCst)
    }

    /// Feeds mic frames to the barge-in detector; true once the user has talked over us for
    /// ~0.4 s. Then the unplayed audio is dropped and what they said so far goes to `carry`.
    fn poll_barge(&mut self, b: &mut Barge) -> bool {
        while let Ok(frame) = self.inbound.try_recv() {
            b.buf.extend(frame);
            while b.buf.len() >= 512 {
                let w: Vec<f32> = b.buf.drain(..512).collect();
                b.vad.accept_waveform(&w);
                while b.vad.front().is_some() {
                    b.vad.pop();
                }
                let rms = (w.iter().map(|v| v * v).sum::<f32>() / 512.0).sqrt();
                // energy gate: echo of our own voice that the phone's AEC missed is faint
                let speech = b.vad.detected() && rms > BARGE_MIN_RMS;
                if std::env::var("YAPFC_DUMP").as_deref() == Ok("1") {
                    b.heard.extend_from_slice(&w);
                }
                if let Some(mut heard) = b.push(w, speech, &self.speech) {
                    heard.append(&mut b.buf);
                    self.carry.append(&mut b.early); // said before our line started playing
                    self.carry.extend(heard); // after anything already kept from the gap
                    self.out.lock().unwrap().clear();
                    return true;
                }
            }
        }
        false
    }

    /// `poll_barge`, except that during the grace window the mic is just drained (like the pickup grace):
    /// a cough, rustle or "uh-huh" right as Claude starts talking must not cut the line off.
    fn poll_barge_after(&mut self, b: &mut Barge, grace_until: Instant) -> bool {
        if Instant::now() < grace_until {
            // not released yet (the clock has not started): they are talking, not reacting to our voice
            let rendering = grace_until > Instant::now() + BARGE_GRACE;
            while let Ok(f) = self.inbound.try_recv() {
                if rendering && b.early.len() < 16_000 * 30 {
                    b.early.extend(f);
                }
            }
            b.buf.clear();
            b.hist.clear();
            b.run = 0;
            b.cand = None;
            return false;
        }
        self.poll_barge(b)
    }

    /// Audio that arrived while nobody was listening (the agent was thinking between turns).
    /// If it holds speech it is kept for the next `listen` instead of being thrown away.
    pub fn stash_gap(&mut self) -> Result<()> {
        let mut audio: Vec<f32> = std::mem::take(&mut self.watch_buf); // not yet handed over by `watch`
        while let Ok(frame) = self.inbound.try_recv() {
            audio.extend(frame);
        }
        if audio.len() < 512 * BARGE_WINDOWS as usize {
            return Ok(());
        }
        if self.has_speech(&audio)? {
            let keep = 16_000 * 45; // the last 45 s
            let from = audio.len().saturating_sub(keep);
            self.carry.extend_from_slice(&audio[from..]);
            self.spoke_in_gap = true;
            info!("kept {:.1}s of speech from while we were thinking", audio.len() as f32 / 16_000.0);
        }
        Ok(())
    }

    fn has_speech(&self, audio: &[f32]) -> Result<bool> {
        let vad = new_vad(&self.speech.models)?;
        let mut run = 0u32;
        for w in audio.chunks_exact(512) {
            vad.accept_waveform(w);
            while vad.front().is_some() {
                vad.pop();
            }
            let rms = (w.iter().map(|v| v * v).sum::<f32>() / 512.0).sqrt();
            run = if vad.detected() && rms > BARGE_MIN_RMS { run + 1 } else { 0 };
            if run >= BARGE_WINDOWS {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// A turn just ended: whatever was heard so far belongs to it, not to the background watcher.
    pub fn mark_handled(&mut self) {
        self.watch_since = now_ms();
        self.watch_buf.clear();
    }

    /// Background listening while the agent works: once the user has spoken and paused, hands back their audio.
    /// Cheap and sync, so the caller can transcribe it after releasing the call lock (speech recognition must never stall a line).
    pub fn watch(&mut self) -> Option<Vec<f32>> {
        while let Ok(f) = self.inbound.try_recv() {
            self.watch_buf.extend(f);
        }
        let last = self.voice.load(SeqCst);
        // no voice yet: keep only a second of lead-in; still talking or just paused: keep it all (45 s at most)
        let keep = if last <= self.watch_since { 16_000 } else { 16_000 * 45 };
        let cut = self.watch_buf.len().saturating_sub(keep);
        self.watch_buf.drain(..cut);
        if last <= self.watch_since || now_ms().saturating_sub(last) < 1500 {
            return None;
        }
        self.watch_since = now_ms();
        let audio = std::mem::take(&mut self.watch_buf);
        (audio.len() >= 8_000).then_some(audio)
    }

    /// Forgets speech kept from the gap (it was only an echo or noise).
    pub fn drop_gap(&mut self) {
        self.carry.clear();
        self.spoke_in_gap = false;
    }

    /// What the user said while nobody was listening (empty if nothing was kept).
    pub async fn gap_words(&self) -> Result<String> {
        if !self.spoke_in_gap || self.carry.is_empty() {
            return Ok(String::new());
        }
        let (sp, s) = (self.speech.clone(), self.carry.clone());
        Ok(tokio::task::spawn_blocking(move || sp.stt.lock().unwrap().transcribe(&s)).await?)
    }

    /// Speaks `text` (blocking until it has been played). The user can talk over it
    /// (barge-in, `self.interrupted`); `YAPFC_BARGE_IN=0` mutes the mic instead (half-duplex).
    pub async fn say(&mut self, text: &str) -> Result<()> {
        // a busy lock means speech recognition is running: assume enrolled, the check itself passes everyone if not
        let verify = self.speech.stt.try_lock().map_or(true, |s| s.has_primary());
        let mut barge = if self.no_barge || std::env::var("YAPFC_BARGE_IN").as_deref() == Ok("0") { None } else { Some(Barge::new(&self.speech.models, verify)?) };
        self.muted.store(barge.is_none(), SeqCst);
        (self.interrupted, self.trusted) = (false, false);
        self.stash_gap()?;
        let mut pre: Rendered = match self.pre.take() {
            Some((t, r)) if t == text => r,
            _ => Vec::new(),
        };
        let t0 = Instant::now();
        let mut grace_until = t0 + Duration::from_secs(600); // no barge-in while the line is still rendering; the clock starts when the voice plays
        // synthesize sentence by sentence: the first one starts playing while the rest renders, but
        // only once the audio in hand outlasts what is left to render (a slow moment on this machine
        // must never leave a gap in the middle of a line)
        let sentences = split_sentences(text);
        let total_chars: usize = sentences.iter().map(|s| s.len()).sum();
        let (mut done_chars, mut synth_secs, mut audio_secs) = (0usize, 0f32, 0f32);
        let mut held: Vec<Vec<u8>> = Vec::new();
        let mut released = false;
        let lens: Vec<usize> = sentences.iter().map(|s| s.len()).collect();
        'sent: for (i, sentence) in sentences.into_iter().enumerate() {
            if self.is_ended() {
                break;
            }
            let chars = sentence.len();
            let next_chars = lens.get(i + 1).copied().unwrap_or(0);
            let (sp, wire, st) = (self.speech.clone(), self.wire, Instant::now());
            let ready = pre.get_mut(i).and_then(|o| o.take());
            let mut synth = tokio::task::spawn_blocking(move || -> Result<Vec<u8>> {
                let (s, rate) = match ready {
                    Some(r) => r,
                    None => sp.tts.lock().unwrap().speak(&sentence)?,
                };
                if wire != Wire::Pcmu {
                    return Ok(pcm16_frames(&resample(&s, rate, wire.rate()), wire.frame_bytes()));
                }
                // soft (default): detour via 6 kHz rolls off the harsh highs; YAPFC_SOFT=0 disables
                let s8 = if std::env::var("YAPFC_SOFT").as_deref() == Ok("0") {
                    resample(&s, rate, RATE)
                } else {
                    resample(&resample(&s, rate, 6000), 6000, RATE)
                };
                Ok(f32_to_ulaw(&s8))
            });
            let ulaw = loop {
                tokio::select! {
                    r = &mut synth => break r??,
                    _ = tokio::time::sleep(Duration::from_millis(20)) => {
                        if let Some(b) = barge.as_mut() {
                            if self.poll_barge_after(b, grace_until) {
                                self.interrupted = true;
                                break 'sent;
                            }
                        }
                    }
                }
            };
            let secs = ulaw.len() as f32 / (self.wire.frame_bytes() as f32 * 50.0);
            info!("tts {:?} since say started: {:.1}s of audio, this sentence took {:?} (RTF {:.2})", t0.elapsed(), secs, st.elapsed(), st.elapsed().as_secs_f32() / secs.max(0.1));
            for c in ulaw.chunks(self.wire.frame_bytes()) {
                let mut f = c.to_vec();
                f.resize(self.wire.frame_bytes(), self.wire.pad());
                held.push(f);
            }
            done_chars += chars;
            synth_secs += st.elapsed().as_secs_f32();
            audio_secs += secs;
            let rest_chars = total_chars.saturating_sub(done_chars) as f32;
            // from this line's own speed so far: audio left to render, and the time that takes
            let rtf = synth_secs / audio_secs.max(0.1);
            let rest_audio = rest_chars * audio_secs / done_chars.max(1) as f32;
            let next_synth = rtf * next_chars as f32 * audio_secs / done_chars.max(1) as f32;
            // no gap if what we hold covers the next sentence, and (when we render slower than we play) the shortfall
            // fast machine (RTF well under 1): playback can never catch up with synthesis, so never hold
            let need = if rtf < 0.7 { 0.0 } else { next_synth.max(rtf * rest_audio - rest_audio) * 1.15 };
            if released || held.len() as f32 * 0.02 >= need {
                self.out.lock().unwrap().extend(held.drain(..));
                if !released {
                    grace_until = Instant::now() + BARGE_GRACE; // the clock starts when the first words actually play
                }
                released = true;
            } else {
                info!("holding playback: {:.1}s in hand, about {:.1}s still to render", held.len() as f32 * 0.02, need);
            }
        }
        if !self.interrupted && !self.is_ended() {
            if !released && !held.is_empty() {
                grace_until = Instant::now() + BARGE_GRACE;
            }
            self.out.lock().unwrap().extend(held.drain(..)); // whatever is left
        }
        while !self.interrupted && !self.out.lock().unwrap().is_empty() && !self.is_ended() {
            tokio::time::sleep(Duration::from_millis(20)).await;
            if let Some(b) = barge.as_mut() {
                b.ending = self.out.lock().unwrap().len() < 50; // 20 ms frames
                self.interrupted = self.poll_barge_after(b, grace_until);
            }
        }
        if self.interrupted {
            info!("barge-in: user talked over us");
            self.trusted = verify;
            self.muted.store(false, SeqCst);
            return Ok(());
        }
        // still unverified when our line ran out (a short "wait, stop"): keep it for `listen`, which
        // voice-checks clips over 1.2 s, instead of dropping it
        let early = barge.as_mut().map(|b| std::mem::take(&mut b.early)).unwrap_or_default();
        if self.has_speech(&early)? {
            info!("kept {:.1}s said while the line was rendering", early.len() as f32 / 16_000.0);
            self.carry.extend(early);
            self.spoke_in_gap = true;
        }
        match barge.and_then(|mut b| b.cand.take()) {
            Some(c) => self.carry.extend(c.audio),
            None => {
                tokio::time::sleep(TAIL_MUTE).await;
                while self.inbound.try_recv().is_ok() {} // drop anything captured while talking
            }
        }
        self.muted.store(false, SeqCst);
        Ok(())
    }

    /// True while the user is talking (or just was): a filler must not cut over them.
    pub fn user_talking(&self) -> bool {
        now_ms().saturating_sub(self.voice.load(SeqCst)) < 800
    }

    /// Queues pre-rendered 24 kHz audio and returns at once: no synthesis, no waiting for it to play.
    pub fn play_cached(&self, pcm24k: &[f32]) {
        let bytes = if self.wire == Wire::Pcmu { f32_to_ulaw(&resample(pcm24k, 24000, RATE)) } else { pcm16_frames(&resample(pcm24k, 24000, self.wire.rate()), self.wire.frame_bytes()) };
        let (fb, pad) = (self.wire.frame_bytes(), self.wire.pad());
        let mut q = self.out.lock().unwrap();
        for c in bytes.chunks(fb) {
            let mut f = c.to_vec();
            f.resize(fb, pad);
            q.push_back(f);
        }
    }

    /// A short "your turn" tone, returning once it has played and its echo is thrown away.
    pub async fn beep(&mut self) {
        let tone: Vec<f32> = (0..4800).map(|i| (i as f32 / 24_000.0 * 880.0 * std::f32::consts::TAU).sin() * 0.25).collect();
        self.play_cached(&tone);
        while !self.out.lock().unwrap().is_empty() && !self.is_ended() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await; // short: they answer fast
        while self.inbound.try_recv().is_ok() {}
    }

    /// Listens for one turn. `Ok(None)` = silence.
    pub async fn listen(&mut self) -> Result<Option<String>> {
        let trusted = std::mem::take(&mut self.trusted);
        let vad = new_vad(&self.speech.models)?;
        let mut buf: Vec<f32> = std::mem::take(&mut self.carry); // what they said while interrupting
        let (start, mut speech_seen) = (Instant::now(), None::<Instant>);
        let mut samples: Vec<f32> = Vec::new();
        // the VAD closes a segment after 0.6 s of silence; we then wait a little longer, in case they
        // were only thinking. Long explanations get more patience than a one-word answer.
        let mut quiet_since: Option<Instant> = None;
        // when the sentence trails off ("I'll be back in a..."), wait a bit more for the rest
        let (mut extra, mut tried, mut early) = (None::<Instant>, false, None::<(String, usize)>);
        let mut pre: Option<(tokio::task::JoinHandle<String>, usize)> = None; // STT started when the segment closed
        let mut pre_done: Option<(String, usize)> = None; // ...and its text once it has finished
        // chunks of a long turn, already cut at a pause and transcribing in the background
        let (mut frozen, mut frozen_text) = (Vec::<tokio::task::JoinHandle<String>>::new(), String::new());
        let mut frozen_len = 0usize; // samples already cut into chunks, so patience counts the whole turn
        'outer: loop {
            if self.is_ended() || start.elapsed() > MAX_LISTEN {
                break;
            }
            if speech_seen.is_none() && start.elapsed() > WAIT_FOR_SPEECH {
                break;
            }
            let frame = match tokio::time::timeout(Duration::from_millis(500), self.inbound.recv()).await {
                Ok(Some(f)) => f,
                Ok(None) => break,
                Err(_) => continue,
            };
            buf.extend(frame);
            while buf.len() >= 512 {
                let w: Vec<f32> = buf.drain(..512).collect();
                vad.accept_waveform(&w);
                if vad.detected() && speech_seen.is_none() {
                    speech_seen = Some(Instant::now());
                }
                if let Some(seg) = vad.front() {
                    samples.extend_from_slice(seg.samples());
                    vad.pop();
                    while let Some(seg) = vad.front() {
                        samples.extend_from_slice(seg.samples());
                        vad.pop();
                    }
                    quiet_since = Some(Instant::now());
                    let rms = (samples.iter().map(|v| v * v).sum::<f32>() / samples.len().max(1) as f32).sqrt();
                    info!("segment closed: {:.1}s heard so far, rms {:.3}", samples.len() as f32 / 16_000.0, rms);
                    if samples.len() >= CHUNK_SAMPLES {
                        frozen_len += samples.len();
                        let (sp, s) = (self.speech.clone(), std::mem::take(&mut samples));
                        frozen.push(tokio::task::spawn_blocking(move || sp.stt.lock().unwrap().transcribe_as(&s, trusted)));
                        (pre, pre_done, early) = (None, None, None);
                    } else if !tried && pre.as_ref().map_or(true, |(h, _)| h.is_finished()) {
                        // transcribe now, while we wait out the patience: if nothing more arrives the text is ready
                        let (sp, s) = (self.speech.clone(), samples.clone());
                        // the tail of a long turn is theirs too: it must not be judged harder than a whole turn
                        let ok = trusted || frozen_len > 0;
                        pre = Some((tokio::task::spawn_blocking(move || sp.stt.lock().unwrap().transcribe_as(&s, ok)), samples.len()));
                        pre_done = None;
                    }
                } else if vad.detected() {
                    quiet_since = None; // they started again: keep listening
                    extra = None;
                }
            }
            if let Some(q) = quiet_since {
                let secs = (frozen_len + samples.len()) as f32 / 16_000.0;
                let patience = Duration::from_millis((MIN_PATIENCE_MS + 120.0 * secs).clamp(MIN_PATIENCE_MS, 1400.0) as u64);
                if pre.as_ref().is_some_and(|(h, _)| h.is_finished()) {
                    let (h, n) = pre.take().unwrap();
                    pre_done = Some((h.await?, n));
                }
                // a clean sentence needs less patience: not before 250 ms, and not when it ends on a hedge
                // ("..., you know.") that Whisper gave a period but that people carry on after
                let complete = !tried
                    && q.elapsed() >= Duration::from_millis(250)
                    && matches!(&pre_done, Some((t, n)) if *n == samples.len() && ends_sentence(t) && !unfinished(t) && !hedged(t) && !continuation(t));
                if complete || q.elapsed() >= patience {
                    if tried {
                        break 'outer;
                    }
                    let tail = match (pre_done.take(), pre.take()) {
                        (Some((t, n)), _) if n == samples.len() => t,
                        (_, Some((h, n))) if n == samples.len() => h.await?,
                        _ if samples.is_empty() => String::new(),
                        _ => {
                            let (sp, s) = (self.speech.clone(), samples.clone());
                            let ok = trusted || frozen_len > 0;
                            tokio::task::spawn_blocking(move || sp.stt.lock().unwrap().transcribe_as(&s, ok)).await?
                        }
                    };
                    let text = join_chunks(&mut frozen_text, &mut frozen, &tail).await?;
                    if text.trim().is_empty() {
                        // a cough or hum, not words: forget it, so the wait-for-speech deadline still applies
                        info!("heard {:.1}s of noise, ignoring it", samples.len() as f32 / 16_000.0);
                        samples.clear();
                        (speech_seen, quiet_since, early) = (None, None, None);
                        continue 'outer;
                    }
                    let trails = unfinished(&text);
                    info!("stt (early) -> {:?}{}", text, if trails { ", sentence unfinished, waiting a bit more" } else { "" });
                    early = Some((text, samples.len()));
                    if !trails {
                        break 'outer;
                    }
                    tried = true;
                    quiet_since = None;
                    extra = Some(Instant::now() + UNFINISHED_WAIT);
                }
            }
            if matches!(extra, Some(x) if Instant::now() >= x) && !vad.detected() {
                break 'outer;
            }
        }
        vad.flush();
        while let Some(seg) = vad.front() {
            samples.extend_from_slice(seg.samples());
            vad.pop();
        }
        self.unfinished = false;
        if samples.is_empty() && frozen.is_empty() && frozen_text.is_empty() {
            return Ok(None);
        }
        if std::env::var("YAPFC_DUMP").as_deref() == Ok("1") {
            dump_wav(&samples, 16_000, "in");
        }
        let text = match early {
            Some((t, n)) if n == samples.len() => t, // nothing new since the early look
            _ => {
                let sp = self.speech.clone();
                let t = Instant::now();
                let ok = trusted || frozen_len > 0;
                let tail = tokio::task::spawn_blocking(move || sp.stt.lock().unwrap().transcribe_as(&samples, ok)).await?;
                let text = join_chunks(&mut frozen_text, &mut frozen, &tail).await?;
                info!("stt {:?} -> {:?}", t.elapsed(), text);
                text
            }
        };
        self.unfinished = unfinished(&text);
        Ok(if text.is_empty() { None } else { Some(text) })
    }

    /// Records up to `want` seconds of the user's speech (silence cut out), giving up after `max`. For voice enrollment.
    pub async fn capture(&mut self, want: f32, max: Duration) -> Result<Vec<f32>> {
        let vad = new_vad(&self.speech.models)?;
        let (start, mut buf, mut out) = (Instant::now(), Vec::<f32>::new(), Vec::<f32>::new());
        while !self.is_ended() && start.elapsed() < max && (out.len() as f32) < want * 16_000.0 {
            match tokio::time::timeout(Duration::from_millis(500), self.inbound.recv()).await {
                Ok(Some(f)) => buf.extend(f),
                Ok(None) => break,
                Err(_) => continue,
            }
            while buf.len() >= 512 {
                let w: Vec<f32> = buf.drain(..512).collect();
                vad.accept_waveform(&w);
                while let Some(seg) = vad.front() {
                    out.extend_from_slice(seg.samples());
                    vad.pop();
                }
            }
        }
        vad.flush();
        while let Some(seg) = vad.front() {
            out.extend_from_slice(seg.samples());
            vad.pop();
        }
        if std::env::var("YAPFC_DUMP").as_deref() == Ok("1") {
            dump_wav(&out, 16_000, "enroll"); // doubles as a recorded test set
        }
        Ok(out)
    }

    /// Hangs up; returns the worst packet-loss percentage seen in either direction, if known.
    pub async fn hangup(self) -> Option<f32> {
        // what the phone reported about our audio (loss, jitter), to tell our side from the network's
        let mut loss = None::<f32>;
        if let Ok(r) = self.pc.get_stats().await {
            let num = |e: &rustrtc::stats::StatsEntry, k: &str| e.values.get(k).and_then(|v| v.as_u64()).unwrap_or(0) as f32;
            let (mut sent, mut phone_lost, mut got, mut we_lost) = (0f32, 0f32, 0f32, 0f32);
            for e in r.entries.iter().filter(|e| format!("{:?}", e.kind).contains("Rtp")) {
                info!("rtp stats {e}");
                match format!("{:?}", e.kind).as_str() {
                    "OutboundRtp" => sent = num(e, "packetsSent"),
                    "RemoteInboundRtp" => phone_lost = num(e, "packetsLost"),
                    "InboundRtp" => (got, we_lost) = (num(e, "packetsReceived"), num(e, "packetsLost")),
                    _ => {}
                }
            }
            if sent > 200.0 && got > 200.0 {
                loss = Some((phone_lost / sent).max(we_lost / (got + we_lost)) * 100.0);
            }
        }
        // let the phone's jitter buffer play out the last word before the BYE cuts it
        tokio::time::sleep(Duration::from_millis(400)).await;
        if !self.is_ended() {
            if let Err(e) = self.dialog.bye().await {
                warn!("bye: {e}");
            }
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        self.pc.close();
        self.token.cancel();
        loss
    }
}

async fn serve_incoming(dl: Arc<DialogLayer>, mut incoming: TransactionReceiver) {
    while let Some(mut tx) = incoming.recv().await {
        let in_dialog = tx.original.to_header().ok().and_then(|h| h.tag().ok().flatten()).is_some();
        if in_dialog {
            if let Some(mut d) = dl.match_dialog(&tx) {
                tokio::spawn(async move { d.handle(&mut tx).await });
                continue;
            }
            tx.reply(rsip::StatusCode::CallTransactionDoesNotExist).await.ok();
        } else {
            tx.reply(rsip::StatusCode::BusyHere).await.ok();
        }
    }
}

/// Splits after `. ! ?` followed by whitespace; never returns an empty list for non-empty text.
/// True when the sentence ends on a hedge people usually continue after, so its period is not trusted.
fn hedged(t: &str) -> bool {
    const HEDGES: [&str; 8] = ["you know", "i mean", "you see", "or something", "and stuff", "kind of", "sort of", "like"];
    let t = t.trim_end_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
    HEDGES.iter().any(|h| t == *h || t.ends_with(&format!(" {h}")))
}

/// True when the text starts lower-case: Whisper's mark for the tail of a sentence ("of the other one."),
/// so its period is not trusted as an end of turn.
fn continuation(t: &str) -> bool {
    t.trim_start().chars().next().is_some_and(|c| c.is_lowercase())
}

/// True when the text ends a sentence (. ? !), not an ellipsis.
fn ends_sentence(t: &str) -> bool {
    let t = t.trim_end();
    (t.ends_with('.') && !t.ends_with("..")) || t.ends_with('?') || t.ends_with('!')
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

impl Drop for Barge {
    fn drop(&mut self) {
        if !self.heard.is_empty() {
            dump_wav(&self.heard, 16000, "barge"); // only filled under YAPFC_DUMP=1
        }
    }
}

/// Debug aid (`YAPFC_DUMP=1`): saves what the engine heard in a turn as a 16 kHz WAV.
fn dump_wav(x: &[f32], rate: u32, tag: &str) {
    let dir = std::path::Path::new(&std::env::var("APPDATA").or_else(|_| std::env::var("HOME")).unwrap_or_default()).join("yap-fc").join("turns");
    let pcm: Vec<u8> = x.iter().flat_map(|&v| ((v.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).collect();
    let mut w = b"RIFF".to_vec();
    for part in [&(36 + pcm.len() as u32).to_le_bytes()[..], b"WAVEfmt ", &16u32.to_le_bytes(), &1u16.to_le_bytes(), &1u16.to_le_bytes(), &rate.to_le_bytes(), &(rate * 2).to_le_bytes(), &2u16.to_le_bytes(), &16u16.to_le_bytes(), b"data", &(pcm.len() as u32).to_le_bytes(), &pcm] {
        w.extend_from_slice(part);
    }
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    if std::fs::create_dir_all(&dir).is_ok() && std::fs::write(dir.join(format!("{tag}-{ms}.wav")), w).is_ok() {
        info!("dumped the turn to {}", dir.join(format!("{tag}-{ms}.wav")).display());
    }
}

fn split_sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        cur.push(c);
        let end = chars.peek().map_or(true, |n| n.is_whitespace());
        // a comma also breaks a sentence so the first audio starts sooner: the first chunk after 2+ words
        // (when 3+ follow), later ones after 6+
        let comma = c == ',' && end && {
            let w = cur.split_whitespace().count();
            w >= 6 || (out.is_empty() && w >= 2 && chars.clone().collect::<String>().split_whitespace().count() >= 3)
        };
        if end && (matches!(c, '.' | '!' | '?') || comma) {
            out.push(std::mem::take(&mut cur));
        }
    }
    out.push(cur);
    out.retain(|s| s.chars().any(|c| c.is_alphanumeric()));
    // a lone trailing word ("Thanks.") renders alone with padding and a stretched vowel: keep it with its line
    if out.len() > 1 && out.last().is_some_and(|s| s.split_whitespace().count() == 1) {
        let last = out.pop().unwrap();
        out.last_mut().unwrap().push_str(&last);
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn short_cut_ins_need_a_word() {
        assert!(super::cuts_in("Stop.") && super::cuts_in("Yeah.") && super::cuts_in("send it today"));
        assert!(!super::cuts_in("*sigh*") && !super::cuts_in("Cryer") && !super::cuts_in("I know") && !super::cuts_in("Ha ha ha!"));
    }

    use super::join_chunks;
    #[tokio::test]
    async fn chunks_join_in_order_and_blank_ones_vanish() {
        let job = |t: &'static str| tokio::spawn(async move { t.to_string() });
        let (mut done, mut jobs) = (String::new(), vec![job("one two."), job("  "), job("three.")]);
        assert_eq!(join_chunks(&mut done, &mut jobs, " four ").await.unwrap(), "one two. three. four");
        assert_eq!(join_chunks(&mut done, &mut jobs, "").await.unwrap(), "one two. three.");
        let (mut d2, mut j2) = (String::new(), vec![]);
        assert_eq!(join_chunks(&mut d2, &mut j2, "hi").await.unwrap(), "hi");
    }
    use super::{ends_sentence, hedged, split_sentences, system_roots, unfinished};
    #[test]
    fn system_roots_are_valid_pem() {
        let pem = String::from_utf8(system_roots()).unwrap();
        assert!(pem.contains("BEGIN CERTIFICATE") && pem.contains("END CERTIFICATE"));
    }
    #[test]
    fn hedges_are_not_trusted_endings() {
        assert!(hedged("It is working, you know.") && hedged("I like it or something.") && hedged("Kind of."));
        assert!(!hedged("I did not know.") && !hedged("Looks good to me.") && !hedged("Deploy it."));
    }
    #[test]
    fn first_clause_splits_at_a_comma() {
        assert_eq!(split_sentences("Okay sure, I can look into that."), ["Okay sure,", " I can look into that."]);
        assert_eq!(split_sentences("Sure, I can look into that.").len(), 1, "one word before the comma");
        assert_eq!(split_sentences("Okay, thanks.").len(), 1, "too short after the comma");
        assert!(ends_sentence("Yes.") && ends_sentence("Really?") && !ends_sentence("Alright,") && !ends_sentence("Well...") && !ends_sentence("All"));
    }
    #[test]
    fn a_lowercase_start_is_a_sentence_tail() {
        assert!(super::continuation("of the other one.") && super::continuation(" and then."));
        assert!(!super::continuation("Of course.") && !super::continuation("42 items.") && !super::continuation(""));
    }
    #[test]
    fn a_lone_last_word_joins_the_line_before() {
        assert_eq!(split_sentences("Dry run first. Thanks."), ["Dry run first. Thanks."]);
        assert_eq!(split_sentences("Yes. Dry run first."), ["Yes.", " Dry run first."]);
    }
    #[test]
    fn spots_unfinished_sentences() {
        for t in ["I'll be back in a", "Well...", "so, I think,", "and", "I was going to"] {
            assert!(unfinished(t), "{t}");
        }
        for t in ["Yeah, go ahead", "Oh yeah", "Not now.", "Deploy it", "What was that?", "I'm back."] {
            assert!(!unfinished(t), "{t}");
        }
    }
    #[test]
    fn splits_and_keeps_text() {
        assert_eq!(split_sentences("Hi there. Done? Yes!"), ["Hi there.", " Done? Yes!"]);
        assert_eq!(split_sentences("version 1.2 is out"), ["version 1.2 is out"]);
        assert!(split_sentences("...").is_empty());
        assert_eq!(split_sentences("Well, sure. One two three four five six, then seven"), ["Well, sure.", " One two three four five six,", " then seven"]);
    }
}

/// Checks the SIP credentials with a REGISTER (no call, nothing rings), then unregisters
/// so a stale contact for this PC never receives calls meant for the phone.
pub async fn verify_account(cfg: &SipConfig) -> Result<()> {
    use rsipstack::dialog::registration::Registration;
    let local_ip = {
        let s = std::net::UdpSocket::bind("0.0.0.0:0")?;
        s.connect("8.8.8.8:53")?;
        s.local_addr()?.ip()
    };
    let token = CancellationToken::new();
    let tl = TransportLayer::new(token.clone());
    let conn = UdpConnection::create_connection(format!("{local_ip}:0").parse()?, None, Some(token.child_token())).await?;
    tl.add_transport(conn.into());
    let endpoint = EndpointBuilder::new().with_cancel_token(token.clone()).with_transport_layer(tl).build();
    let inner = endpoint.inner.clone();
    tokio::spawn(async move { endpoint.serve().await });
    let cred = Credential { username: cfg.user.clone(), password: cfg.pass.clone(), realm: None, auth_username: None };
    let mut reg = Registration::new(inner, Some(cred));
    let server: rsip::Uri = format!("sip:{}", cfg.domain).try_into()?;
    let res = tokio::time::timeout(Duration::from_secs(12), reg.register(server.clone(), Some(60))).await;
    let out = match res {
        Err(_) => Err(anyhow!("no answer from {}, check the domain and your internet", cfg.domain)),
        Ok(Err(e)) => Err(anyhow!("could not reach {}: {e}", cfg.domain)),
        Ok(Ok(r)) if r.status_code == rsip::StatusCode::OK => {
            let _ = tokio::time::timeout(Duration::from_secs(5), reg.register(server, Some(0))).await;
            Ok(())
        }
        Ok(Ok(r)) => match r.status_code.code() {
            401 | 403 | 407 => Err(anyhow!("wrong username or password")),
            c => Err(anyhow!("the server answered {c}")),
        },
    };
    token.cancel();
    out
}

/// A voice sample as an 8 kHz mono WAV, run through the same soft + u-law path as a real call.
/// `hd`: as an Opus call sounds; else as a normal-quality (µ-law) one, where `soft` applies.
pub fn preview_wav(sp: &Speech, text: &str, sid: i32, soft: bool, hd: bool) -> Result<Vec<u8>> {
    let (s, rate) = sp.tts.lock().unwrap().speak_as(text, sid)?;
    let (out_rate, pcm): (u32, Vec<u8>) = if hd {
        (24000, pcm16_frames(&resample(&s, rate, 24000), 2))
    } else {
        let s8 = if soft { resample(&resample(&s, rate, 6000), 6000, RATE) } else { resample(&s, rate, RATE) };
        (RATE, f32_to_ulaw(&s8).into_iter().flat_map(|u| crate::codec::ulaw_to_linear(u).to_le_bytes()).collect())
    };
    let mut w = Vec::with_capacity(44 + pcm.len());
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + pcm.len() as u32).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes()); // PCM
    w.extend_from_slice(&1u16.to_le_bytes()); // mono
    w.extend_from_slice(&out_rate.to_le_bytes());
    w.extend_from_slice(&(out_rate * 2).to_le_bytes());
    w.extend_from_slice(&2u16.to_le_bytes());
    w.extend_from_slice(&16u16.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
    w.extend_from_slice(&pcm);
    Ok(w)
}

pub fn load_speech(models_dir: &str) -> Result<Arc<Speech>> {
    let models = Models::new(models_dir);
    let (stt, tts) = (Stt::new(&models)?, Tts::new(&models)?);
    // warm-up: the first inference of each model is several times slower (graph setup)
    let _ = tts.speak("Hello there, this is a warm up sentence.");
    Ok(Arc::new(Speech { stt: Mutex::new(stt), tts: Mutex::new(tts), models }))
}

/// The text of the chunks cut so far (waiting for any still transcribing) followed by the open tail.
async fn join_chunks(done: &mut String, jobs: &mut Vec<tokio::task::JoinHandle<String>>, tail: &str) -> Result<String> {
    for j in jobs.drain(..) {
        let t = j.await?;
        if !t.trim().is_empty() {
            if !done.is_empty() {
                done.push(' ');
            }
            done.push_str(t.trim());
        }
    }
    Ok(match (done.is_empty(), tail.trim().is_empty()) {
        (_, true) => done.clone(),
        (true, false) => tail.trim().to_string(),
        _ => format!("{} {}", done, tail.trim()),
    })
}
