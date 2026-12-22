//! Acceso a los dispositivos de audio de cada sistema.
//!
//! - **Captura** (lo que suena en el servidor o en el cliente):
//!   - Windows: WASAPI en modo *loopback* sobre la salida predeterminada. Captura la mezcla de
//!     todo lo que suena, sin dispositivo virtual. WASAPI convierte al formato de 48 kHz estéreo
//!     en el propio sistema.
//!   - macOS: un dispositivo de entrada. macOS no permite capturar la salida del sistema sin un
//!     driver virtual, así que hay que instalar uno (p. ej. BlackHole) y crear una salida
//!     múltiple que lo incluya; luego se elige con `--audio-device`.
//! - **Reproducción**: la salida predeterminada, vía `cpal` (WASAPI en Windows, CoreAudio en
//!   macOS).
//!
//! - Linux: `cpal` sobre ALSA. Con PulseAudio o PipeWire, la captura usa el *monitor* de la
//!   salida predeterminada (el canal que muestra lo que suena), que esos servidores exponen como
//!   un dispositivo de entrada.

use std::sync::mpsc::Sender;

use ringbuf::HeapProd;
use tokio::sync::mpsc::UnboundedReceiver;

use super::AudioError;

/// Muestras intercaladas que caben en el búfer de reproducción (≈1 s a 48 kHz estéreo y margen
/// para dispositivos con más canales). El límite real de latencia lo impone el receptor.
pub const RING_SAMPLES: usize = 48_000 * 8;

/// Formato de un flujo de audio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub rate: u32,
    pub channels: usize,
}

/// Captura abierta. Al soltarla se detiene el dispositivo.
pub struct Capture {
    pub format: Format,
    /// Bloques de muestras intercaladas tal como llegan del dispositivo.
    pub samples: UnboundedReceiver<Vec<f32>>,
    _stop: Stop,
}

/// Reproducción abierta. Lo que se escribe en `ring` suena por la salida predeterminada.
pub struct Playback {
    pub format: Format,
    pub ring: HeapProd<f32>,
    _stop: Stop,
}

/// Al soltarlo se cierra el canal, y el hilo del dispositivo termina y libera el stream.
struct Stop(#[allow(dead_code)] Sender<()>);

/// Abre la captura. `device` es el dispositivo de entrada (solo se usa en macOS).
pub fn open_capture(device: Option<&str>) -> Result<Capture, AudioError> {
    imp::open_capture(device)
}

/// Abre la reproducción en la salida predeterminada.
pub fn open_playback() -> Result<Playback, AudioError> {
    imp::open_playback()
}

#[cfg(windows)]
mod imp {
    use std::{
        collections::VecDeque,
        sync::mpsc::{self, Receiver, SyncSender, TryRecvError},
        thread,
    };

    use tokio::sync::mpsc::unbounded_channel;
    use wasapi::{
        get_default_device, initialize_mta, Direction, SampleType, ShareMode, WaveFormat,
    };

    use super::{cpal_io, Capture, Format, Playback, Stop, RING_SAMPLES};
    use crate::audio::{io_error, AudioError, CHANNELS, SAMPLE_RATE};

    pub fn open_capture(_device: Option<&str>) -> Result<Capture, AudioError> {
        let (samples_tx, samples) = unbounded_channel();
        let (stop_tx, stop_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("my-kvm-audio-capture".into())
            .spawn(move || loopback(samples_tx, stop_rx, ready_tx))
            .map_err(io_error)?;
        let format = wait_ready(ready_rx)?;
        Ok(Capture {
            format,
            samples,
            _stop: Stop(stop_tx),
        })
    }

    pub fn open_playback() -> Result<Playback, AudioError> {
        cpal_io::open_playback(RING_SAMPLES)
    }

    /// Hilo de captura en loopback. Las llamadas a COM son de este hilo, así que se inicializan
    /// aquí.
    fn loopback(
        samples: tokio::sync::mpsc::UnboundedSender<Vec<f32>>,
        stop: Receiver<()>,
        ready: SyncSender<Result<Format, AudioError>>,
    ) {
        let _ = initialize_mta();
        let setup = (|| -> Result<_, wasapi::WasapiError> {
            // Loopback: se pide la salida predeterminada y se captura desde ella.
            let device = get_default_device(&Direction::Render)?;
            let mut client = device.get_iaudioclient()?;
            // WASAPI convierte al formato pedido (autoconvert = true), así que no hace falta
            // remuestrear en Windows.
            let format = WaveFormat::new(
                32,
                32,
                &SampleType::Float,
                SAMPLE_RATE as usize,
                CHANNELS,
                None,
            );
            let (period, _) = client.get_periods()?;
            client.initialize_client(
                &format,
                period,
                &Direction::Capture,
                &ShareMode::Shared,
                true,
            )?;
            let event = client.set_get_eventhandle()?;
            let capture = client.get_audiocaptureclient()?;
            client.start_stream()?;
            Ok((client, event, capture))
        })();

        let (client, event, capture) = match setup {
            Ok(parts) => parts,
            Err(e) => {
                let _ = ready.send(Err(AudioError::Device(format!("loopback de Windows: {e}"))));
                return;
            }
        };
        let _ = ready.send(Ok(Format {
            rate: SAMPLE_RATE,
            channels: CHANNELS,
        }));

        let mut bytes = VecDeque::new();
        loop {
            if matches!(stop.try_recv(), Err(TryRecvError::Disconnected)) {
                break;
            }
            // En loopback WASAPI no avisa mientras no suena nada: el timeout es normal.
            if event.wait_for_event(100).is_err() {
                continue;
            }
            if capture.read_from_device_to_deque(&mut bytes).is_err() {
                break;
            }
            if !bytes.is_empty() {
                let raw: Vec<u8> = bytes.drain(..).collect();
                let block: Vec<f32> = raw
                    .chunks_exact(4)
                    .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                    .collect();
                if samples.send(block).is_err() {
                    break;
                }
            }
        }
        let _ = client.stop_stream();
    }

    fn wait_ready(ready: Receiver<Result<Format, AudioError>>) -> Result<Format, AudioError> {
        ready
            .recv()
            .map_err(|_| AudioError::Device("el hilo de captura terminó sin avisar".into()))?
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod imp {
    use std::sync::mpsc;

    use tokio::sync::mpsc::unbounded_channel;

    use super::{cpal_io, Capture, Playback, Stop, RING_SAMPLES};
    use crate::audio::AudioError;

    pub fn open_capture(device: Option<&str>) -> Result<Capture, AudioError> {
        let (samples_tx, samples) = unbounded_channel();
        let (stop_tx, stop_rx) = mpsc::channel();
        let format = cpal_io::open_input(device, samples_tx, stop_rx)?;
        Ok(Capture {
            format,
            samples,
            _stop: Stop(stop_tx),
        })
    }

    pub fn open_playback() -> Result<Playback, AudioError> {
        cpal_io::open_playback(RING_SAMPLES)
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod imp {
    use super::{Capture, Playback};
    use crate::audio::AudioError;

    pub fn open_capture(_device: Option<&str>) -> Result<Capture, AudioError> {
        Err(AudioError::Unavailable)
    }

    pub fn open_playback() -> Result<Playback, AudioError> {
        Err(AudioError::Unavailable)
    }
}

/// Reproducción y captura de entrada con `cpal` (Windows, macOS y Linux).
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
mod cpal_io {
    use std::{
        sync::mpsc::{self, Receiver, SyncSender},
        thread,
    };

    use cpal::{
        traits::{DeviceTrait, HostTrait, StreamTrait},
        FromSample, Sample, SampleFormat, SizedSample,
    };
    use ringbuf::{
        traits::{Consumer, Split},
        HeapCons, HeapRb,
    };
    use tokio::sync::mpsc::UnboundedSender;

    use super::{Format, Playback, Stop};
    use crate::audio::{io_error, AudioError};

    pub fn open_playback(capacity: usize) -> Result<Playback, AudioError> {
        let (producer, consumer) = HeapRb::<f32>::new(capacity).split();
        let (stop_tx, stop_rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("my-kvm-audio-playback".into())
            .spawn(move || play(consumer, stop_rx, ready_tx))
            .map_err(io_error)?;
        let format = wait_ready(ready_rx)?;
        Ok(Playback {
            format,
            ring: producer,
            _stop: Stop(stop_tx),
        })
    }

    /// Abre la entrada (o la predeterminada si `name` es `None`) y envía sus bloques.
    pub fn open_input(
        name: Option<&str>,
        samples: UnboundedSender<Vec<f32>>,
        stop: Receiver<()>,
    ) -> Result<Format, AudioError> {
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let name = name.map(str::to_owned);
        thread::Builder::new()
            .name("my-kvm-audio-capture".into())
            .spawn(move || capture(name, samples, stop, ready_tx))
            .map_err(io_error)?;
        wait_ready(ready_rx)
    }

    fn wait_ready(ready: Receiver<Result<Format, AudioError>>) -> Result<Format, AudioError> {
        ready
            .recv()
            .map_err(|_| AudioError::Device("el hilo de audio terminó sin avisar".into()))?
    }

    fn play(
        consumer: HeapCons<f32>,
        stop: Receiver<()>,
        ready: SyncSender<Result<Format, AudioError>>,
    ) {
        match build_output(consumer) {
            Ok((stream, format)) => {
                let _ = ready.send(Ok(format));
                // El stream vive mientras el hilo espera; al soltar `Playback` se cierra el canal.
                let _ = stop.recv();
                drop(stream);
            }
            Err(e) => {
                let _ = ready.send(Err(e));
            }
        }
    }

    fn build_output(mut consumer: HeapCons<f32>) -> Result<(cpal::Stream, Format), AudioError> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| AudioError::Device("no hay dispositivo de salida".into()))?;
        let supported = device.default_output_config().map_err(device_error)?;
        let format = Format {
            rate: supported.sample_rate().0,
            channels: usize::from(supported.channels()),
        };
        let config = supported.config();
        let report = |e: cpal::StreamError| tracing::warn!("salida de audio: {e}");
        let stream = match supported.sample_format() {
            SampleFormat::F32 => device.build_output_stream(
                &config,
                move |out: &mut [f32], _: &cpal::OutputCallbackInfo| fill(&mut consumer, out),
                report,
                None,
            ),
            SampleFormat::I16 => device.build_output_stream(
                &config,
                move |out: &mut [i16], _: &cpal::OutputCallbackInfo| fill(&mut consumer, out),
                report,
                None,
            ),
            other => {
                return Err(AudioError::Device(format!(
                    "formato de salida no soportado: {other:?}"
                )))
            }
        }
        .map_err(device_error)?;
        stream.play().map_err(device_error)?;
        Ok((stream, format))
    }

    /// Copia del búfer al dispositivo. Dentro del callback de audio no se bloquea ni se reserva
    /// memoria: si faltan muestras se completa con silencio.
    fn fill<T: SizedSample + FromSample<f32>>(consumer: &mut HeapCons<f32>, out: &mut [T]) {
        for sample in out.iter_mut() {
            *sample = T::from_sample(consumer.try_pop().unwrap_or(0.0));
        }
    }

    fn capture(
        name: Option<String>,
        samples: UnboundedSender<Vec<f32>>,
        stop: Receiver<()>,
        ready: SyncSender<Result<Format, AudioError>>,
    ) {
        match build_input(name.as_deref(), samples) {
            Ok((stream, format)) => {
                let _ = ready.send(Ok(format));
                let _ = stop.recv();
                drop(stream);
            }
            Err(e) => {
                let _ = ready.send(Err(e));
            }
        }
    }

    fn build_input(
        name: Option<&str>,
        samples: UnboundedSender<Vec<f32>>,
    ) -> Result<(cpal::Stream, Format), AudioError> {
        let host = cpal::default_host();
        let device = match name {
            Some(wanted) => find_input(&host, wanted)?,
            None => default_input(&host)?,
        };
        let supported = device.default_input_config().map_err(device_error)?;
        let format = Format {
            rate: supported.sample_rate().0,
            channels: usize::from(supported.channels()),
        };
        let config = supported.config();
        let report = |e: cpal::StreamError| tracing::warn!("entrada de audio: {e}");
        let stream = match supported.sample_format() {
            SampleFormat::F32 => {
                let tx = samples;
                device.build_input_stream(
                    &config,
                    move |data: &[f32], _: &cpal::InputCallbackInfo| {
                        let _ = tx.send(data.to_vec());
                    },
                    report,
                    None,
                )
            }
            SampleFormat::I16 => {
                let tx = samples;
                device.build_input_stream(
                    &config,
                    move |data: &[i16], _: &cpal::InputCallbackInfo| {
                        let _ = tx.send(data.iter().map(|s| f32::from_sample(*s)).collect());
                    },
                    report,
                    None,
                )
            }
            other => {
                return Err(AudioError::Device(format!(
                    "formato de entrada no soportado: {other:?}"
                )))
            }
        }
        .map_err(device_error)?;
        stream.play().map_err(device_error)?;
        Ok((stream, format))
    }

    /// Entrada con el nombre pedido. Si no existe, el error lista las disponibles para facilitar
    /// elegir una.
    fn find_input(host: &cpal::Host, wanted: &str) -> Result<cpal::Device, AudioError> {
        let devices: Vec<cpal::Device> = host.input_devices().map_err(device_error)?.collect();
        if let Some(device) = devices
            .iter()
            .find(|d| d.name().ok().as_deref() == Some(wanted))
        {
            return Ok(device.clone());
        }
        let names: Vec<String> = devices.iter().filter_map(|d| d.name().ok()).collect();
        Err(AudioError::Device(format!(
            "no hay un dispositivo de entrada «{wanted}». Disponibles: {}",
            names.join(", ")
        )))
    }

    /// Entrada predeterminada. En Linux se prefiere un monitor (la salida del sistema) frente al
    /// micrófono: es lo que se quiere compartir.
    fn default_input(host: &cpal::Host) -> Result<cpal::Device, AudioError> {
        #[cfg(target_os = "linux")]
        {
            let monitor = host.input_devices().map_err(device_error)?.find(|d| {
                d.name()
                    .is_ok_and(|name| name.to_lowercase().contains("monitor"))
            });
            if let Some(device) = monitor {
                return Ok(device);
            }
        }
        host.default_input_device()
            .ok_or_else(|| AudioError::Device("no hay dispositivo de entrada".into()))
    }

    fn device_error(error: impl std::fmt::Display) -> AudioError {
        AudioError::Device(error.to_string())
    }
}
