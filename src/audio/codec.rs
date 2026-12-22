//! Codificación Opus del audio: 48 kHz, estéreo, tramas de 20 ms.
//!
//! Opus es el códec estándar para audio interactivo: baja latencia, buena calidad para voz y
//! música a bitrates moderados, y ocultación de pérdidas integrada (PLC).

use opus::{Application, Bitrate, Channels};

use super::{AudioError, CHANNELS, FRAME_SAMPLES, SAMPLE_RATE};

/// Bitrate objetivo. 128 kbit/s estéreo da música limpia con margen sobre la red local.
const BITRATE: i32 = 128_000;
/// Tamaño máximo de un paquete Opus de 20 ms (la biblioteca recomienda reservar 4000 bytes).
const MAX_PACKET: usize = 4000;

pub struct Encoder {
    inner: opus::Encoder,
    buffer: Vec<u8>,
}

impl Encoder {
    pub fn new() -> Result<Self, AudioError> {
        let mut inner = opus::Encoder::new(SAMPLE_RATE, Channels::Stereo, Application::Audio)
            .map_err(codec_error)?;
        inner
            .set_bitrate(Bitrate::Bits(BITRATE))
            .map_err(codec_error)?;
        Ok(Self {
            inner,
            buffer: vec![0; MAX_PACKET],
        })
    }

    /// Codifica exactamente una trama: `FRAME_SAMPLES` frames estéreo intercalados.
    pub fn encode(&mut self, frame: &[f32]) -> Result<Vec<u8>, AudioError> {
        debug_assert_eq!(frame.len(), FRAME_SAMPLES * CHANNELS);
        let len = self
            .inner
            .encode_float(frame, &mut self.buffer)
            .map_err(codec_error)?;
        Ok(self.buffer[..len].to_vec())
    }
}

pub struct Decoder {
    inner: opus::Decoder,
}

impl Decoder {
    pub fn new() -> Result<Self, AudioError> {
        let inner = opus::Decoder::new(SAMPLE_RATE, Channels::Stereo).map_err(codec_error)?;
        Ok(Self { inner })
    }

    /// Decodifica un paquete. Con `None` (paquete perdido) genera una trama de ocultación (PLC)
    /// que continúa la señal anterior en lugar de un corte de silencio.
    pub fn decode(&mut self, packet: Option<&[u8]>) -> Result<Vec<f32>, AudioError> {
        let mut out = vec![0.0; FRAME_SAMPLES * CHANNELS];
        let frames = self
            .inner
            .decode_float(packet.unwrap_or(&[]), &mut out, false)
            .map_err(codec_error)?;
        out.truncate(frames * CHANNELS);
        Ok(out)
    }
}

fn codec_error(error: opus::Error) -> AudioError {
    AudioError::Codec(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(frame: usize, freq: f32) -> Vec<f32> {
        (0..FRAME_SAMPLES)
            .flat_map(|i| {
                let t = (frame * FRAME_SAMPLES + i) as f32 / SAMPLE_RATE as f32;
                let s = 0.5 * (2.0 * std::f32::consts::PI * freq * t).sin();
                [s, s]
            })
            .collect()
    }

    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
    }

    #[test]
    fn a_tone_survives_encoding_and_decoding() {
        let mut encoder = Encoder::new().unwrap();
        let mut decoder = Decoder::new().unwrap();
        // Primeras tramas: el códec necesita unas pocas para converger.
        let mut last = Vec::new();
        for frame in 0..10 {
            let packet = encoder.encode(&sine(frame, 440.0)).unwrap();
            assert!(packet.len() < MAX_PACKET);
            last = decoder.decode(Some(&packet)).unwrap();
        }
        assert_eq!(last.len(), FRAME_SAMPLES * CHANNELS);
        assert!(rms(&last) > 0.2, "la señal decodificada es demasiado débil");
    }

    #[test]
    fn concealment_produces_a_full_frame_without_input() {
        let mut encoder = Encoder::new().unwrap();
        let mut decoder = Decoder::new().unwrap();
        for frame in 0..10 {
            let packet = encoder.encode(&sine(frame, 440.0)).unwrap();
            decoder.decode(Some(&packet)).unwrap();
        }
        let concealed = decoder.decode(None).unwrap();
        assert_eq!(concealed.len(), FRAME_SAMPLES * CHANNELS);
        assert!(
            rms(&concealed) > 0.0,
            "PLC no debería dar silencio tras un tono"
        );
    }

    #[test]
    fn garbage_packets_are_reported_not_panicked() {
        let mut decoder = Decoder::new().unwrap();
        // Un paquete de longitud cero dentro de la biblioteca es "ocultación"; un paquete
        // con cabecera inválida debe dar error, no pánico.
        let result = decoder.decode(Some(&[0xFF, 0xFF, 0xFF]));
        assert!(result.is_ok() || matches!(result, Err(AudioError::Codec(_))));
    }
}
