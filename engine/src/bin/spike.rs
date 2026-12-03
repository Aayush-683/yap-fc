//! Spike: call the phone over SIP with SDES-SRTP, play a tone, record the reply to a WAV.
//! Env: YAPFC_SIP_USER, YAPFC_SIP_PASS, YAPFC_SIP_DOMAIN (default sip.linphone.org).
use anyhow::{anyhow, Result};
use bytes::Bytes;
use rsipstack::dialog::authenticate::Credential;
use rsipstack::dialog::dialog_layer::DialogLayer;
use rsipstack::dialog::invitation::InviteOption;
use rsipstack::sip as rsip;
use rsipstack::sip::prelude::HeadersExt;
use rsipstack::transaction::TransactionReceiver;
use rsipstack::transport::{udp::UdpConnection, TransportLayer};
use rsipstack::EndpointBuilder;
use rustrtc::config::{AudioCapability, Keying, MediaCapabilities};
use rustrtc::media::{sample_track, AudioFrame, MediaKind, MediaSample, MediaStreamTrack};
use rustrtc::{PeerConnection, RtcConfiguration, RtpCodecParameters, SdpType, SessionDescription};
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use tracing::info;

const RATE: u32 = 8000;
const FRAME: usize = 160; // 20 ms at 8 kHz

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(std::env::var("RUST_LOG").unwrap_or("info,hickory_net=warn,hickory_resolver=warn".into()))
        .init();
    let user = std::env::var("YAPFC_SIP_USER")?;
    let pass = std::env::var("YAPFC_SIP_PASS")?;
    let domain = std::env::var("YAPFC_SIP_DOMAIN").unwrap_or("sip.linphone.org".into());

    // the interface the OS routes to the internet (skips VMware/Hyper-V adapters)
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
    let incoming = endpoint.incoming_transactions()?;
    let dl = Arc::new(DialogLayer::new(endpoint.inner.clone()));
    let (state_tx, mut state_rx) = dl.new_dialog_state_channel();
    let sip_addr = endpoint.get_addrs().first().ok_or(anyhow!("no sip addr"))?.clone();

    let ep = endpoint.inner.clone();
    tokio::spawn(async move { endpoint.serve().await });
    tokio::spawn(serve_incoming(dl.clone(), incoming));
    tokio::spawn(async move { while let Some(s) = state_rx.recv().await { info!("dialog: {s}"); } });

    // media: SDES-SRTP (Linphone default is SRTP mandatory), PCMU only
    let mut cfg = RtcConfiguration::sip();
    cfg.keying = Keying::Sdes;
    cfg.bind_ips = vec![local_ip];
    let mut caps = MediaCapabilities::default();
    caps.audio = vec![AudioCapability { payload_type: 0, codec_name: "PCMU".into(), clock_rate: RATE, channels: 1, ..Default::default() }];
    cfg.media_capabilities = Some(caps);
    let pc = PeerConnection::new(cfg);
    let (source, track, _) = sample_track(MediaKind::Audio, 64);
    pc.add_track(track, RtpCodecParameters { payload_type: 0, name: "PCMU".into(), clock_rate: RATE, channels: 1 })?;
    let offer = pc.create_offer().await?;
    pc.set_local_description(offer)?;
    pc.wait_for_gathering_complete().await;
    let offer_sdp = pc.local_description().ok_or(anyhow!("no local sdp"))?.to_sdp_string();
    info!("offer:\n{offer_sdp}");

    let aor = format!("sip:{user}@{domain}");
    let contact = rsip::Uri {
        scheme: Some(rsip::Scheme::Sip),
        auth: Some(rsip::Auth { user: user.clone(), password: None }),
        host_with_port: sip_addr.addr.into(),
        params: vec![],
        headers: vec![],
    };
    let opt = InviteOption {
        callee: aor.clone().try_into()?,
        caller: aor.try_into()?,
        caller_display_name: Some("Claude".into()),
        contact,
        credential: Some(Credential { username: user, password: pass, realm: None, auth_username: None }),
        offer: Some(offer_sdp.into_bytes()),
        ..Default::default()
    };
    let _ = ep;
    info!("dialing...");
    let (dialog, resp) = dl.do_invite(opt, state_tx).await?;
    let resp = resp.ok_or(anyhow!("no response"))?;
    if resp.status_code != rsip::StatusCode::OK {
        return Err(anyhow!("call failed: {}", resp.status_code));
    }
    let answer = String::from_utf8_lossy(resp.body()).to_string();
    info!("answered:\n{answer}");
    pc.set_remote_description(SessionDescription::parse(SdpType::Answer, &answer)?).await?;

    // record whatever the phone sends
    let rx_track = pc.get_transceivers().into_iter().find(|t| t.kind() == rustrtc::MediaKind::Audio)
        .and_then(|t| t.receiver()).ok_or(anyhow!("no receiver"))?.track();
    let rec = tokio::spawn(async move {
        let mut ulaw = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(12), async {
            while let Ok(MediaSample::Audio(f)) = rx_track.recv().await { ulaw.extend_from_slice(&f.data); }
        }).await;
        ulaw
    });

    // 3 s of beeps (440 Hz, on/off every 250 ms), then silence
    let mut ts: u32 = 0;
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    for i in 0..600u32 {
        tick.tick().await;
        let beep = i < 150 && (i / 12) % 2 == 0;
        let frame: Vec<u8> = (0..FRAME).map(|n| {
            let t = (ts as usize + n) as f32 / RATE as f32;
            let s = if beep { ((t * 440.0 * std::f32::consts::TAU).sin() * 8000.0) as i16 } else { 0 };
            linear_to_ulaw(s)
        }).collect();
        if source.send_audio(AudioFrame { rtp_timestamp: ts, clock_rate: RATE, data: Bytes::from(frame), ..Default::default() }).is_err() { break; }
        ts = ts.wrapping_add(FRAME as u32);
    }

    let ulaw = rec.await?;
    info!("received {} bytes of audio ({:.1}s)", ulaw.len(), ulaw.len() as f32 / RATE as f32);
    write_wav("yapfc-spike.wav", &ulaw)?;
    dialog.bye().await.ok();
    tokio::time::sleep(Duration::from_millis(500)).await;
    Ok(())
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

fn linear_to_ulaw(s: i16) -> u8 {
    const BIAS: i32 = 0x84;
    let mut x = s as i32;
    let sign = if x < 0 { x = -x; 0x80 } else { 0 };
    x = (x + BIAS).min(32635 + BIAS);
    let mut exp = 7;
    while exp > 0 && x & (0x4000 >> (7 - exp)) == 0 {
        exp -= 1;
    }
    let mant = (x >> (exp + 3)) & 0x0F;
    !(sign | (exp << 4) | mant) as u8
}

fn ulaw_to_linear(u: u8) -> i16 {
    let u = !u;
    let sign = u & 0x80;
    let exp = ((u >> 4) & 0x07) as i32;
    let mant = (u & 0x0F) as i32;
    let x = (((mant << 3) + 0x84) << exp) - 0x84;
    (if sign != 0 { -x } else { x }) as i16
}

fn write_wav(path: &str, ulaw: &[u8]) -> Result<()> {
    let pcm: Vec<u8> = ulaw.iter().flat_map(|&u| ulaw_to_linear(u).to_le_bytes()).collect();
    let mut w = Vec::with_capacity(44 + pcm.len());
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + pcm.len() as u32).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&16u32.to_le_bytes());
    w.extend_from_slice(&1u16.to_le_bytes()); // PCM
    w.extend_from_slice(&1u16.to_le_bytes()); // mono
    w.extend_from_slice(&RATE.to_le_bytes());
    w.extend_from_slice(&(RATE * 2).to_le_bytes());
    w.extend_from_slice(&2u16.to_le_bytes());
    w.extend_from_slice(&16u16.to_le_bytes());
    w.extend_from_slice(b"data");
    w.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
    w.extend_from_slice(&pcm);
    std::fs::write(path, w)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ulaw_roundtrip_is_close() {
        for s in [-30000i16, -1000, -10, 0, 10, 1000, 30000] {
            let back = ulaw_to_linear(linear_to_ulaw(s));
            assert!((back as i32 - s as i32).abs() <= (s as i32).abs() / 16 + 8, "{s} -> {back}");
        }
    }
}
