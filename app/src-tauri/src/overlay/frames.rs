//! Recording frames shared by the legacy overlay and the future native host.
//! The engine's phase stream is authoritative; rendering does not poll the
//! engine lock or create a timer outside recording.

use std::time::Duration;

use tokio::sync::watch;
use tokio::time::{Instant, MissedTickBehavior};

use crate::audio_capture::{AudioLevelSnapshot, AudioWaveformSnapshot};
use crate::event_payloads::OverlayAudioLevelPayload;
use crate::pipeline::{PipelineState, PresentationPhase};

const FRAME_INTERVAL: Duration = Duration::from_millis(33);
const PRIME_INTERVAL: Duration = Duration::from_millis(50);

/// Sample independently of the OS window and serialize only in the renderer's
/// adapter. A watch stream coalesces transitions; the epoch still identifies a
/// new recording if the consumer missed the preceding Idle transition.
pub(super) async fn drive_waveform(
    mut phase: watch::Receiver<PresentationPhase>,
    mut read_levels: impl FnMut() -> AudioLevelSnapshot,
    mut read_waveform: impl FnMut() -> AudioWaveformSnapshot,
    mut render: impl FnMut(OverlayAudioLevelPayload),
) {
    loop {
        let recording = *phase.borrow_and_update();
        if recording.state == PipelineState::Recording {
            let mut ticks = tokio::time::interval(FRAME_INTERVAL);
            ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
            let mut last_seq = 0;
            let mut last_prime = None;
            loop {
                tokio::select! {
                    biased;
                    result = phase.changed() => {
                        if result.is_err() {
                            return;
                        }
                        break;
                    }
                    _ = ticks.tick() => {}
                }
                let levels = read_levels();
                let frame = if levels.seq == 0 {
                    let now = Instant::now();
                    if let Some(previous) = last_prime {
                        if now - previous < PRIME_INTERVAL {
                            continue;
                        }
                    }
                    last_prime = Some(now);
                    OverlayAudioLevelPayload {
                        seq: 0,
                        rms: 0.0,
                        peak: 0.0,
                        wave_seq: Some(0),
                        mins: Some(Vec::new()),
                        maxes: Some(Vec::new()),
                    }
                } else if levels.seq == last_seq {
                    continue;
                } else {
                    last_seq = levels.seq;
                    let wave = read_waveform();
                    OverlayAudioLevelPayload {
                        seq: levels.seq,
                        rms: levels.rms,
                        peak: levels.peak,
                        wave_seq: Some(wave.seq),
                        mins: Some(wave.mins),
                        maxes: Some(wave.maxes),
                    }
                };
                if *phase.borrow() == recording {
                    render(frame);
                }
            }
        } else if phase.changed().await.is_err() {
            return;
        }
    }
}
