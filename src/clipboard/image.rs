//! Codificación PNG de imágenes del portapapeles.
//!
//! Las imágenes viajan como PNG RGBA de 8 bits para no saturar la red. Los
//! límites se comprueban antes de reservar memoria: un mensaje malformado no
//! puede pedir un buffer enorme.

use std::{fmt, io::Cursor};

/// Tamaño máximo del RGBA sin comprimir (64 MiB).
pub const MAX_RAW_BYTES: usize = 64 * 1024 * 1024;
/// Tamaño máximo del PNG transmitido (8 MiB; deja margen al límite de 16 MiB por trama).
pub const MAX_PNG_BYTES: usize = 8 * 1024 * 1024;

/// Imagen decodificada: píxeles RGBA de 8 bits, filas de arriba a abajo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ImageError {
    /// Supera un límite de tamaño.
    TooLarge(usize),
    /// Datos inconsistentes o que no son un PNG RGBA de 8 bits.
    Invalid(String),
}

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge(bytes) => write!(f, "imagen demasiado grande ({bytes} bytes)"),
            Self::Invalid(msg) => write!(f, "imagen no válida: {msg}"),
        }
    }
}

impl std::error::Error for ImageError {}

fn invalid(e: impl fmt::Display) -> ImageError {
    ImageError::Invalid(e.to_string())
}

/// Bytes RGBA de una imagen, con control de desbordamiento.
fn raw_len(width: u32, height: u32) -> Result<usize, ImageError> {
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| ImageError::Invalid("dimensiones fuera de rango".into()))
}

/// Codifica RGBA de 8 bits en PNG. Rechaza imágenes que superen los límites.
pub fn encode(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, ImageError> {
    let expected = raw_len(width, height)?;
    if rgba.len() != expected {
        return Err(ImageError::Invalid(format!(
            "se esperaban {expected} bytes y llegaron {}",
            rgba.len()
        )));
    }
    if expected > MAX_RAW_BYTES {
        return Err(ImageError::TooLarge(expected));
    }

    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().map_err(invalid)?;
        writer.write_image_data(rgba).map_err(invalid)?;
    }
    if out.len() > MAX_PNG_BYTES {
        return Err(ImageError::TooLarge(out.len()));
    }
    Ok(out)
}

/// Decodifica un PNG RGBA de 8 bits. Comprueba dimensiones antes de reservar memoria.
pub fn decode(bytes: &[u8]) -> Result<Image, ImageError> {
    if bytes.len() > MAX_PNG_BYTES {
        return Err(ImageError::TooLarge(bytes.len()));
    }

    let mut reader = png::Decoder::new(Cursor::new(bytes))
        .read_info()
        .map_err(invalid)?;
    let (width, height, color, depth) = {
        let info = reader.info();
        (info.width, info.height, info.color_type, info.bit_depth)
    };
    if color != png::ColorType::Rgba || depth != png::BitDepth::Eight {
        return Err(ImageError::Invalid(
            "solo se admiten PNG RGBA de 8 bits".into(),
        ));
    }

    let size = raw_len(width, height)?;
    if size > MAX_RAW_BYTES {
        return Err(ImageError::TooLarge(size));
    }
    let mut rgba = vec![0; size];
    let frame = reader.next_frame(&mut rgba).map_err(invalid)?;
    if frame.buffer_size() != size {
        return Err(ImageError::Invalid("tamaño de imagen inconsistente".into()));
    }
    Ok(Image {
        width,
        height,
        rgba,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient(width: u32, height: u32) -> Vec<u8> {
        (0..width * height)
            .flat_map(|i| [i as u8, (i * 3) as u8, (i * 7) as u8, 255])
            .collect()
    }

    #[test]
    fn roundtrip_keeps_pixels() {
        let rgba = gradient(4, 3);
        let png = encode(4, 3, &rgba).unwrap();
        let back = decode(&png).unwrap();
        assert_eq!(back.width, 4);
        assert_eq!(back.height, 3);
        assert_eq!(back.rgba, rgba);
    }

    #[test]
    fn encode_rejects_wrong_buffer_length() {
        assert!(matches!(
            encode(2, 2, &[0; 15]),
            Err(ImageError::Invalid(_))
        ));
    }

    #[test]
    fn decode_rejects_garbage() {
        assert!(matches!(
            decode(b"no soy un png"),
            Err(ImageError::Invalid(_))
        ));
    }

    #[test]
    fn decode_rejects_oversized_input() {
        let big = vec![0u8; MAX_PNG_BYTES + 1];
        assert_eq!(decode(&big), Err(ImageError::TooLarge(MAX_PNG_BYTES + 1)));
    }

    #[test]
    fn raw_size_overflow_is_an_error() {
        assert!(matches!(
            raw_len(u32::MAX, u32::MAX),
            Err(ImageError::Invalid(_))
        ));
        assert!(matches!(
            encode(u32::MAX, u32::MAX, &[]),
            Err(ImageError::Invalid(_))
        ));
    }
}
