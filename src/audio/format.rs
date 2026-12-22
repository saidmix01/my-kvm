//! Conversión de formato del audio: número de canales y frecuencia de muestreo.
//!
//! Todo el audio viaja por la red a 48 kHz estéreo (lo que Opus maneja mejor). Los dispositivos
//! pueden tener otra frecuencia o más canales, así que esta conversión se aplica en cada extremo:
//! antes de codificar (captura → 48 kHz estéreo) y después de decodificar (48 kHz estéreo →
//! formato del dispositivo de salida).
//!
//! La remuestración usa `rubato` con interpolación sinc (calidad de estudio, no lineal). Si las
//! frecuencias coinciden, no se remuestrea y el audio pasa tal cual.

use rubato::{
    calculate_cutoff, Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType,
    WindowFunction,
};

use super::AudioError;

/// Frames de entrada por bloque de remuestreo (10 ms a 48 kHz). Bloques cortos dan poca latencia.
const RESAMPLE_CHUNK: usize = 480;

/// Convierte audio intercalado de un formato a otro.
pub struct Converter {
    in_channels: usize,
    out_channels: usize,
    resampler: Option<SincFixedIn<f32>>,
    /// Muestras por canal de salida aún sin procesar por el remuestreador.
    pending: Vec<Vec<f32>>,
}

impl Converter {
    pub fn new(
        in_rate: u32,
        in_channels: usize,
        out_rate: u32,
        out_channels: usize,
    ) -> Result<Self, AudioError> {
        if in_channels == 0 || out_channels == 0 || in_rate == 0 || out_rate == 0 {
            return Err(AudioError::Format("formato de audio vacío".into()));
        }
        let resampler = if in_rate == out_rate {
            None
        } else {
            let parameters = SincInterpolationParameters {
                sinc_len: 128,
                f_cutoff: calculate_cutoff(128, WindowFunction::BlackmanHarris2),
                oversampling_factor: 256,
                interpolation: SincInterpolationType::Linear,
                window: WindowFunction::BlackmanHarris2,
            };
            let ratio = f64::from(out_rate) / f64::from(in_rate);
            Some(
                SincFixedIn::<f32>::new(ratio, 1.1, parameters, RESAMPLE_CHUNK, out_channels)
                    .map_err(|e| AudioError::Format(e.to_string()))?,
            )
        };
        Ok(Self {
            in_channels,
            out_channels,
            resampler,
            pending: vec![Vec::new(); out_channels],
        })
    }

    /// Convierte un trozo de audio intercalado. El resultado puede estar vacío mientras el
    /// remuestreador acumula un bloque completo.
    pub fn process(&mut self, input: &[f32]) -> Result<Vec<f32>, AudioError> {
        let mapped = map_channels(input, self.in_channels, self.out_channels);
        let Some(resampler) = self.resampler.as_mut() else {
            return Ok(mapped);
        };

        let channels = self.out_channels;
        for (index, sample) in mapped.iter().enumerate() {
            self.pending[index % channels].push(*sample);
        }

        let mut out = Vec::new();
        while self.pending[0].len() >= RESAMPLE_CHUNK {
            let chunk: Vec<Vec<f32>> = self
                .pending
                .iter_mut()
                .map(|channel| channel.drain(..RESAMPLE_CHUNK).collect())
                .collect();
            let resampled = resampler
                .process(chunk.as_slice(), None)
                .map_err(|e| AudioError::Format(e.to_string()))?;
            let frames = resampled[0].len();
            out.reserve(frames * channels);
            for frame in 0..frames {
                for channel in &resampled {
                    out.push(channel[frame]);
                }
            }
        }
        Ok(out)
    }
}

/// Ajusta el número de canales de audio intercalado. Mono → estéreo duplica; estéreo → mono
/// promedia; más de dos canales se reducen a los dos primeros (frontales).
fn map_channels(input: &[f32], from: usize, to: usize) -> Vec<f32> {
    if from == to {
        return input.to_vec();
    }
    let mut out = Vec::with_capacity(input.len() / from * to);
    for frame in input.chunks_exact(from) {
        match to {
            1 => out.push(frame.iter().sum::<f32>() / from as f32),
            _ => {
                for channel in 0..to {
                    out.push(frame[channel.min(from - 1)]);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mono_is_duplicated_to_stereo() {
        assert_eq!(map_channels(&[0.5, -0.5], 1, 2), vec![0.5, 0.5, -0.5, -0.5]);
    }

    #[test]
    fn stereo_is_averaged_to_mono() {
        assert_eq!(map_channels(&[1.0, 0.0, 0.2, 0.4], 2, 1), vec![0.5, 0.3]);
    }

    #[test]
    fn surround_keeps_the_front_pair() {
        let six = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0];
        assert_eq!(map_channels(&six, 6, 2), vec![1.0, 2.0]);
    }

    #[test]
    fn same_format_passes_through_untouched() {
        let mut converter = Converter::new(48_000, 2, 48_000, 2).unwrap();
        let input = [0.1, -0.1, 0.2, -0.2];
        assert_eq!(converter.process(&input).unwrap(), input.to_vec());
    }

    #[test]
    fn resampling_keeps_the_duration_of_the_signal() {
        // 1 s a 44.1 kHz mono → ~1 s a 48 kHz estéreo.
        let mut converter = Converter::new(44_100, 1, 48_000, 2).unwrap();
        let mut total = 0;
        for _ in 0..(44_100 / RESAMPLE_CHUNK) {
            let block: Vec<f32> = (0..RESAMPLE_CHUNK)
                .map(|i| (i as f32 * 0.05).sin())
                .collect();
            total += converter.process(&block).unwrap().len();
        }
        // Frames (mitad de muestras) cercanos a 48 000, con el retardo del filtro al principio.
        let frames = total / 2;
        assert!((47_000..=48_000).contains(&frames), "frames: {frames}");
    }

    #[test]
    fn empty_formats_are_rejected() {
        assert!(Converter::new(0, 2, 48_000, 2).is_err());
        assert!(Converter::new(48_000, 0, 48_000, 2).is_err());
    }
}
