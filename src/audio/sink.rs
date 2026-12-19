//! Lado receptor: paquetes del canal de audio → búfer de jitter → Opus → dispositivo de salida.
//!
//! Hay dos relojes: el de la red (llegan paquetes) y el del dispositivo de salida (consume
//! muestras). El búfer de jitter absorbe la variación de la red y un temporizador de 20 ms
//! entrega una trama por periodo al anillo de reproducción. Si el anillo se llena, la trama se
//! descarta para no acumular latencia.

use std::{
    io,
    time::{Duration, Instant},
};

use ringbuf::{
    traits::{Observer, Producer},
    HeapProd,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{mpsc, watch},
    task::JoinHandle,
    time::{interval, Interval},
};
use tracing::{debug, warn};

use super::{
    codec::Decoder,
    device::Format,
    format::Converter,
    jitter::{JitterBuffer, Playout},
    wire::{self, Packet},
    AudioError, CHANNELS, FRAME_MS, SAMPLE_RATE,
};

/// Paquetes que hay que tener antes de empezar a sonar (60 ms): absorbe el jitter normal.
const PREBUFFER: usize = 3;
/// Techo de latencia en el búfer de jitter (200 ms).
const MAX_JITTER_PACKETS: usize = 10;
/// Techo de latencia en el anillo de reproducción (200 ms).
const MAX_RING_MS: usize = 200;
/// Paquetes entre la lectura de la red y el búfer.
const INBOX_PACKETS: usize = 64;
/// Sin ningún paquete (ni latidos) en este tiempo, el emisor se da por caído.
const PEER_TIMEOUT: Duration = Duration::from_secs(10);

/// Recibe audio de `stream` y lo escribe en `ring`, que lo reproduce en `format`.
pub async fn run<S>(
    stream: S,
    mut ring: HeapProd<f32>,
    format: Format,
    mut shutdown: watch::Receiver<bool>,
) -> Result<(), AudioError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut reader, _) = tokio::io::split(stream);
    let (inbox_tx, mut inbox) = mpsc::channel::<Packet>(INBOX_PACKETS);
    let mut reading: JoinHandle<io::Result<()>> = tokio::spawn(async move {
        loop {
            let packet = wire::read_packet(&mut reader).await?;
            if inbox_tx.send(packet).await.is_err() {
                return Ok(());
            }
        }
    });

    let mut decoder = Decoder::new()?;
    let mut converter = Converter::new(SAMPLE_RATE, CHANNELS, format.rate, format.channels)?;
    let mut jitter = JitterBuffer::new(PREBUFFER, MAX_JITTER_PACKETS);
    let ring_limit = format.rate as usize * format.channels * MAX_RING_MS / 1000;
    let mut ticks: Interval = interval(Duration::from_millis(u64::from(FRAME_MS)));
    let mut overflow: u64 = 0;
    let mut concealed: u64 = 0;
    let mut last_packet = Instant::now();

    let outcome: Result<(), AudioError> = loop {
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break Ok(());
                }
            }
            result = &mut reading => {
                break match result {
                    Ok(Ok(())) => Ok(()),
                    Ok(Err(e)) => Err(AudioError::Io(e)),
                    Err(e) => Err(AudioError::Io(io::Error::other(e))),
                };
            }
            packet = inbox.recv() => {
                let Some(packet) = packet else {
                    break Ok(()); // la conexión se ha cerrado
                };
                last_packet = Instant::now();
                jitter.push(packet.seq, packet.payload);
            }
            _ = ticks.tick() => {
                if last_packet.elapsed() > PEER_TIMEOUT {
                    break Err(AudioError::Io(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "el emisor de audio no responde",
                    )));
                }
                let decoded = match jitter.pop() {
                    Playout::Wait => continue,
                    Playout::Packet(payload) => match decoder.decode(Some(&payload)) {
                        Ok(pcm) => pcm,
                        Err(e) => {
                            debug!("audio: paquete corrupto, se oculta: {e}");
                            concealed += 1;
                            decoder.decode(None)?
                        }
                    },
                    Playout::Lost => {
                        concealed += 1;
                        decoder.decode(None)?
                    }
                };

                let out = converter.process(&decoded)?;
                if ring.occupied_len() + out.len() > ring_limit {
                    // El dispositivo va más lento que la red: se descarta para no acumular retraso.
                    overflow += 1;
                    continue;
                }
                ring.push_slice(&out);
            }
        }
    };

    if concealed > 0 || overflow > 0 || jitter.dropped() > 0 {
        warn!(
            concealed,
            overflow,
            late = jitter.dropped(),
            "audio: calidad de la recepción"
        );
    }
    reading.abort();
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_limit_matches_the_latency_budget() {
        let format = Format {
            rate: 48_000,
            channels: 2,
        };
        let limit = format.rate as usize * format.channels * MAX_RING_MS / 1000;
        assert_eq!(limit, 19_200);
    }
}
