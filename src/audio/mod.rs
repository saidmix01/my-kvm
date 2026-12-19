//! Compartir el audio del sistema entre servidor y cliente.
//!
//! El audio viaja por un **canal propio**, separado del de ratón, teclado y portapapeles, para
//! que un archivo grande o un corte de control nunca retrasen la música. Usa su propio puerto
//! TCP (por defecto `24802`), con el mismo TLS y las mismas huellas emparejadas que el canal de
//! control.
//!
//! Cada equipo declara un papel:
//! - [`Role::Send`]: captura lo que suena en él y lo envía.
//! - [`Role::Receive`]: reproduce lo que le llega.
//!
//! El flujo va en un solo sentido a la vez, y el sentido lo decide el papel de cada equipo: el
//! servidor puede enviar al cliente, o el cliente al servidor. Dos equipos con el mismo papel no
//! se conectan.
//!
//! Pipeline:
//! ```text
//! captura → formato 48 kHz estéreo → Opus (20 ms) → TLS/TCP ─┐
//!                                                             ▼
//! dispositivo ← conversión ← Opus ← búfer de jitter ← TLS/TCP
//! ```

// Fuera de Windows, macOS y Linux no hay dispositivos: el código de esos backends no se usa.
#![cfg_attr(
    not(any(windows, target_os = "macos", target_os = "linux")),
    allow(dead_code)
)]

mod codec;
mod device;
mod format;
mod jitter;
mod sink;
mod source;
mod transport;
mod wire;

use std::{fmt, io};

use clap::ValueEnum;
use serde::{Deserialize, Serialize};

pub use transport::{connect, serve};

/// Puerto TCP por defecto del canal de audio (el de control es el 24800).
pub const DEFAULT_PORT: u16 = 24802;
/// Frecuencia interna del audio. Es la que Opus maneja con todas sus funciones.
pub const SAMPLE_RATE: u32 = 48_000;
/// Canales internos: estéreo.
pub const CHANNELS: usize = 2;
/// Duración de cada trama Opus en milisegundos.
pub const FRAME_MS: u32 = 20;
/// Frames por trama (muestras por canal).
pub const FRAME_SAMPLES: usize = (SAMPLE_RATE * FRAME_MS / 1000) as usize;

/// Papel de este equipo en el canal de audio.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// Sin audio compartido.
    #[default]
    Off,
    /// Envía el audio que suena en este equipo.
    Send,
    /// Reproduce el audio que llega del otro equipo.
    Receive,
}

/// Configuración del canal de audio de este equipo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub role: Role,
    /// Puerto TCP del canal de audio. En el servidor es el que escucha; en el cliente, el que
    /// usa para conectar.
    pub port: u16,
    /// Dispositivo de entrada a capturar. Solo en macOS (un driver virtual como BlackHole);
    /// en Windows se captura la salida predeterminada.
    pub device: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            role: Role::Off,
            port: DEFAULT_PORT,
            device: None,
        }
    }
}

impl Config {
    pub fn enabled(&self) -> bool {
        self.role != Role::Off
    }
}

/// Errores del canal de audio.
#[derive(Debug)]
pub enum AudioError {
    /// El sistema no tiene implementación de audio (solo se usa fuera de Windows, macOS y Linux).
    #[cfg_attr(
        any(windows, target_os = "macos", target_os = "linux"),
        allow(dead_code)
    )]
    Unavailable,
    /// Un dispositivo de audio no se puede abrir o falló.
    Device(String),
    /// El formato de audio no se puede convertir.
    Format(String),
    /// Opus ha fallado.
    Codec(String),
    /// Error de red o de protocolo.
    Io(io::Error),
}

impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable => write!(
                f,
                "audio compartido no disponible: solo hay implementación en Windows, macOS y Linux"
            ),
            Self::Device(msg) => write!(f, "dispositivo de audio: {msg}"),
            Self::Format(msg) => write!(f, "formato de audio: {msg}"),
            Self::Codec(msg) => write!(f, "códec Opus: {msg}"),
            Self::Io(e) => write!(f, "audio: {e}"),
        }
    }
}

impl std::error::Error for AudioError {}

pub(crate) fn io_error(error: io::Error) -> AudioError {
    AudioError::Io(error)
}

#[cfg(test)]
mod tests {
    use std::{
        f32::consts::TAU,
        sync::{Arc, Mutex},
        time::Duration,
    };

    use ringbuf::{
        traits::{Consumer, Split},
        HeapRb,
    };
    use tokio::{
        sync::{mpsc, watch},
        time::sleep,
    };

    use super::{
        device::Format, device::RING_SAMPLES, sink, source, AudioError, CHANNELS, SAMPLE_RATE,
    };

    fn tone(sample: usize, rate: u32, freq: f32) -> f32 {
        0.5 * (TAU * freq * sample as f32 / rate as f32).sin()
    }

    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len().max(1) as f32).sqrt()
    }

    /// Emisor y receptor reales sobre un canal en memoria: captura simulada a 44.1 kHz mono,
    /// salida simulada a 48 kHz estéreo. Comprueba que el audio llega con la duración y el
    /// nivel esperados tras pasar por remuestreo, Opus, búfer de jitter y anillo.
    #[tokio::test]
    async fn audio_crosses_the_pipeline_at_real_time() {
        let (wire_a, wire_b) = tokio::io::duplex(1 << 20);
        let (stop_tx, stop_rx) = watch::channel(false);

        // Captura: 1 s de tono en bloques de 10 ms, a ritmo real.
        let (capture_tx, capture_rx) = mpsc::unbounded_channel::<Vec<f32>>();
        let capture_format = Format {
            rate: 44_100,
            channels: 1,
        };
        tokio::spawn(async move {
            let block = 441;
            for index in 0..100 {
                let samples: Vec<f32> = (0..block)
                    .map(|i| tone(index * block + i, 44_100, 440.0))
                    .collect();
                if capture_tx.send(samples).is_err() {
                    break;
                }
                sleep(Duration::from_millis(10)).await;
            }
        });
        let source = tokio::spawn(source::run(
            wire_a,
            capture_rx,
            capture_format,
            stop_rx.clone(),
        ));

        // Salida: anillo que se vacía en otra tarea, como haría el dispositivo.
        let (ring_tx, mut ring_rx) = HeapRb::<f32>::new(RING_SAMPLES).split();
        let playback_format = Format {
            rate: SAMPLE_RATE,
            channels: CHANNELS,
        };
        let sink = tokio::spawn(sink::run(wire_b, ring_tx, playback_format, stop_rx.clone()));

        let received = Arc::new(Mutex::new(Vec::<f32>::new()));
        let sink_out = Arc::clone(&received);
        let drain = tokio::spawn(async move {
            loop {
                let mut buffer = [0.0f32; 1024];
                let n = ring_rx.pop_slice(&mut buffer);
                sink_out.lock().unwrap().extend_from_slice(&buffer[..n]);
                sleep(Duration::from_millis(5)).await;
            }
        });

        sleep(Duration::from_millis(1_400)).await;
        stop_tx.send(true).unwrap();
        let source_result = source.await.unwrap();
        let sink_result = sink.await.unwrap();
        drain.abort();

        // El emisor termina al acabar su captura (1 s) y cierra la conexión: el receptor ve el
        // fin de flujo. Ambos cierres son correctos; lo que cuenta es lo que llegó antes.
        assert!(source_result.is_ok(), "emisor: {source_result:?}");
        let sink_closed_cleanly = match &sink_result {
            Ok(()) => true,
            Err(AudioError::Io(e)) => e.kind() == std::io::ErrorKind::UnexpectedEof,
            Err(_) => false,
        };
        assert!(sink_closed_cleanly, "receptor: {sink_result:?}");

        let samples = received.lock().unwrap().clone();
        let seconds = samples.len() as f32 / (SAMPLE_RATE as usize * CHANNELS) as f32;
        // Casi todo el segundo debe llegar: se pierde el arranque del búfer (60 ms) y algo de
        // retardo del remuestreo, nada más.
        assert!(seconds > 0.85, "solo llegaron {seconds:.2} s de audio");
        // El tono tiene amplitud 0.5, así que su RMS ronda 0.35 tras el códec.
        assert!(
            rms(&samples) > 0.2,
            "nivel demasiado bajo: {}",
            rms(&samples)
        );
    }

    #[test]
    fn rms_helper_is_sane() {
        assert!((rms(&[0.5, -0.5, 0.5, -0.5]) - 0.5).abs() < 1e-6);
    }
}
