//! Lado emisor: captura → 48 kHz estéreo → Opus → paquetes por el canal de audio.
//!
//! La captura y el envío van desacoplados por una cola acotada. Si la red se atasca, la cola se
//! llena y se descartan paquetes nuevos: la latencia del emisor queda acotada en lugar de crecer
//! sin límite.

use std::{
    io,
    time::{Duration, Instant},
};

use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{mpsc, watch},
    task::JoinHandle,
    time::{interval, timeout, Interval},
};
use tracing::{debug, warn};

use super::{
    codec::Encoder,
    device::Format,
    format::Converter,
    wire::{self, Packet},
    AudioError, CHANNELS, FRAME_MS, FRAME_SAMPLES, SAMPLE_RATE,
};

/// Paquetes en cola antes de descartar. Con tramas de 20 ms, 25 son medio segundo.
const QUEUE_PACKETS: usize = 25;
/// Un hueco mayor que esto entre bloques de captura se rellena con silencio.
const GAP_TOLERANCE: Duration = Duration::from_millis(50);
/// Sin escritura completada en este tiempo el par se da por muerto.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// Límite del silencio insertado de una vez, para no inventar grandes cantidades de muestras.
const MAX_GAP_FILL: Duration = Duration::from_secs(1);

/// Envía el audio capturado por `samples` (en `format`) por `stream` hasta que se corte la
/// captura, la conexión o llegue `shutdown`.
pub async fn run<S>(
    stream: S,
    mut samples: mpsc::UnboundedReceiver<Vec<f32>>,
    format: Format,
    mut shutdown: watch::Receiver<bool>,
) -> Result<(), AudioError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (_, mut writer) = tokio::io::split(stream);
    let (packets_tx, mut packets_rx) = mpsc::channel::<Packet>(QUEUE_PACKETS);
    let mut writing: JoinHandle<io::Result<()>> = tokio::spawn(async move {
        while let Some(packet) = packets_rx.recv().await {
            timeout(WRITE_TIMEOUT, wire::write_packet(&mut writer, &packet))
                .await
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::TimedOut, "el receptor no responde")
                })??;
        }
        Ok(())
    });

    let mut converter = Converter::new(format.rate, format.channels, SAMPLE_RATE, CHANNELS)?;
    let mut encoder = Encoder::new()?;
    let mut gaps = Gaps::new(Instant::now());
    let mut pcm: Vec<f32> = Vec::new();
    let mut seq: u32 = 0;
    let mut dropped: u64 = 0;
    // Latido: si no hay captura (en Windows, el loopback calla con el sistema en silencio), se
    // envía silencio igualmente. El receptor usa esos paquetes para saber que el par sigue vivo.
    let mut heartbeat: Interval = interval(Duration::from_millis(u64::from(FRAME_MS)));

    let outcome: Result<(), AudioError> = loop {
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break Ok(());
                }
            }
            result = &mut writing => {
                // El envío ha terminado: conexión cerrada o error de escritura.
                break match result {
                    Ok(Ok(())) => Ok(()),
                    Ok(Err(e)) => Err(AudioError::Io(e)),
                    Err(e) => Err(AudioError::Io(io::Error::other(e))),
                };
            }
            _ = heartbeat.tick() => {
                let silence = gaps.idle(Instant::now());
                pcm.resize(pcm.len() + silence_samples(silence), 0.0);
            }
            block = samples.recv() => {
                let Some(block) = block else {
                    break Ok(()); // la captura se ha cerrado
                };
                let duration = frames_duration(block.len(), format);
                let silence = gaps.before(Instant::now(), duration);
                pcm.resize(pcm.len() + silence_samples(silence), 0.0);
                pcm.extend(converter.process(&block)?);
            }
        }

        // Todo lo acumulado se codifica en tramas completas. Un fallo de cola es solo pérdida:
        // el receptor oculta paquetes perdidos, así que no se detiene la captura por ello.
        while pcm.len() >= FRAME_SAMPLES * CHANNELS {
            let frame: Vec<f32> = pcm.drain(..FRAME_SAMPLES * CHANNELS).collect();
            let payload = encoder.encode(&frame)?;
            let packet = Packet { seq, payload };
            seq = seq.wrapping_add(1);
            if packets_tx.try_send(packet).is_err() {
                dropped += 1;
                if dropped % 100 == 1 {
                    warn!(
                        dropped,
                        "audio: la red no sigue el ritmo; se descartan paquetes"
                    );
                }
            }
        }
    };

    debug!(sent = seq, dropped, "audio: emisor detenido");
    writing.abort();
    outcome
}

/// Duración de `samples` muestras intercaladas en `format`.
fn frames_duration(samples: usize, format: Format) -> Duration {
    let frames = samples / format.channels.max(1);
    Duration::from_secs_f64(frames as f64 / f64::from(format.rate))
}

/// Muestras intercaladas (estéreo, 48 kHz) que equivalen a un silencio de `duration`.
fn silence_samples(duration: Duration) -> usize {
    (duration.as_secs_f64() * f64::from(SAMPLE_RATE)) as usize * CHANNELS
}

/// Detecta huecos en la captura. WASAPI en loopback no entrega nada mientras no suena audio, y
/// sin relleno el receptor vería el tiempo comprimido. Calcula cuánto silencio falta antes de
/// cada bloque a partir del reloj de pared.
struct Gaps {
    /// Hasta qué instante del reloj de pared ya hay audio representado.
    covered_until: Instant,
}

impl Gaps {
    fn new(now: Instant) -> Self {
        Self { covered_until: now }
    }

    /// Silencio a insertar antes de un bloque que llega en `now` y dura `duration`. Solo se
    /// rellena si el hueco supera `GAP_TOLERANCE`: la captura siempre llega con algo de jitter.
    fn before(&mut self, now: Instant, duration: Duration) -> Duration {
        let silence = self.catch_up(now, GAP_TOLERANCE);
        let start = self.covered_until.max(now);
        self.covered_until = start + duration;
        silence
    }

    /// Silencio del latido: se llama en cada periodo de 20 ms, así que se rellena con un
    /// margen de una trama para mantener el ritmo de paquetes incluso sin audio.
    fn idle(&mut self, now: Instant) -> Duration {
        self.catch_up(now, Duration::from_millis(u64::from(FRAME_MS)))
    }

    fn catch_up(&mut self, now: Instant, tolerance: Duration) -> Duration {
        if now > self.covered_until + tolerance {
            let silence = (now - self.covered_until).min(MAX_GAP_FILL);
            self.covered_until += silence;
            silence
        } else {
            Duration::ZERO
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continuous_blocks_need_no_silence() {
        let start = Instant::now();
        let mut gaps = Gaps::new(start);
        let step = Duration::from_millis(10);
        assert_eq!(gaps.before(start, step), Duration::ZERO);
        assert_eq!(gaps.before(start + step, step), Duration::ZERO);
        assert_eq!(gaps.before(start + 2 * step, step), Duration::ZERO);
    }

    #[test]
    fn a_silent_stretch_is_filled_with_silence() {
        let start = Instant::now();
        let mut gaps = Gaps::new(start);
        gaps.before(start, Duration::from_millis(10));
        // Nada durante medio segundo: al volver deben insertarse ~490 ms de silencio.
        let silence = gaps.before(
            start + Duration::from_millis(500),
            Duration::from_millis(10),
        );
        assert!(
            silence >= Duration::from_millis(480),
            "silencio: {silence:?}"
        );
        assert!(silence <= Duration::from_millis(500));
    }

    #[test]
    fn filling_is_capped() {
        let start = Instant::now();
        let mut gaps = Gaps::new(start);
        gaps.before(start, Duration::from_millis(10));
        let silence = gaps.before(start + Duration::from_secs(60), Duration::from_millis(10));
        assert_eq!(silence, MAX_GAP_FILL);
    }

    #[test]
    fn heartbeat_keeps_the_timeline_moving_during_silence() {
        let start = Instant::now();
        let mut gaps = Gaps::new(start);
        // Sin ningún bloque, cada latido de 20 ms añade ~20 ms de silencio a partir del último.
        let mut total = Duration::ZERO;
        for tick in 1..=10 {
            let silence = gaps.idle(start + Duration::from_millis(20 * tick));
            total += silence;
        }
        assert!(
            total >= Duration::from_millis(180),
            "silencio total: {total:?}"
        );
        assert!(
            total <= Duration::from_millis(200),
            "silencio total: {total:?}"
        );
    }

    #[test]
    fn idle_does_nothing_while_audio_is_on_time() {
        let start = Instant::now();
        let mut gaps = Gaps::new(start);
        gaps.before(start, Duration::from_millis(20));
        assert_eq!(gaps.idle(start + Duration::from_millis(10)), Duration::ZERO);
    }

    #[test]
    fn silence_sample_count_matches_duration() {
        assert_eq!(silence_samples(Duration::from_secs(1)), 96_000);
        assert_eq!(silence_samples(Duration::from_millis(10)), 960);
    }

    #[test]
    fn block_duration_is_computed_from_frames() {
        let format = Format {
            rate: 44_100,
            channels: 2,
        };
        let duration = frames_duration(44_100 * 2, format);
        assert!((duration.as_secs_f64() - 1.0).abs() < 1e-9);
    }
}
