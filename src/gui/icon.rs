//! Iconos de la aplicación: el de la ventana y el de la bandeja (con un punto de estado).

use std::io::Cursor;

/// Icono grande, para la ventana.
const WINDOW_PNG: &[u8] = include_bytes!("../../assets/icons/linux/256x256.png");
/// Icono para la bandeja: el sistema lo reduce, y 64 px se ve mejor que 32 en pantallas densas.
#[cfg(any(windows, target_os = "macos"))]
const TRAY_PNG: &[u8] = include_bytes!("../../assets/icons/linux/64x64.png");

/// Imagen RGBA de 8 bits.
pub struct Rgba {
    pub data: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Decodifica un PNG RGBA de 8 bits.
fn decode(bytes: &[u8]) -> Option<Rgba> {
    let mut reader = png::Decoder::new(Cursor::new(bytes)).read_info().ok()?;
    let mut data = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut data).ok()?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    data.truncate(info.buffer_size());
    Some(Rgba {
        data,
        width: info.width,
        height: info.height,
    })
}

/// Icono de la ventana.
pub fn window() -> Option<Rgba> {
    decode(WINDOW_PNG)
}

/// Icono de la bandeja con un punto del color del estado en la esquina inferior derecha.
#[cfg(any(windows, target_os = "macos"))]
pub fn tray(dot: [u8; 3]) -> Option<Rgba> {
    let mut icon = decode(TRAY_PNG)?;
    paint_dot(&mut icon, dot);
    Some(icon)
}

/// Dibuja un círculo con borde blanco, suavizado en el contorno.
#[cfg(any(windows, target_os = "macos", test))]
fn paint_dot(icon: &mut Rgba, [r, g, b]: [u8; 3]) {
    let size = icon.width.min(icon.height) as f32;
    let radius = size * 0.22;
    let ring = size * 0.05;
    let cx = icon.width as f32 - radius - ring - 1.0;
    let cy = icon.height as f32 - radius - ring - 1.0;
    for y in 0..icon.height {
        for x in 0..icon.width {
            let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
            let color = if d <= radius {
                [r, g, b]
            } else if d <= radius + ring {
                [255, 255, 255]
            } else {
                continue;
            };
            // Borde exterior suavizado: cubre menos cuanto más cerca del límite.
            let cover = ((radius + ring + 0.5 - d).clamp(0.0, 1.0) * 255.0) as u32;
            let i = ((y * icon.width + x) * 4) as usize;
            let px = &mut icon.data[i..i + 4];
            for (dst, src) in px.iter_mut().zip([color[0], color[1], color[2]]) {
                *dst = ((u32::from(*dst) * (255 - cover) + u32::from(src) * cover) / 255) as u8;
            }
            px[3] = px[3].max(cover as u8);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_icon_decodes_as_256_square() {
        let icon = window().expect("el PNG de la ventana debe decodificarse");
        assert_eq!((icon.width, icon.height), (256, 256));
        assert_eq!(icon.data.len(), 256 * 256 * 4);
    }

    #[test]
    fn tray_icon_decodes_and_has_the_right_size() {
        let icon = decode(include_bytes!("../../assets/icons/linux/64x64.png")).unwrap();
        assert_eq!((icon.width, icon.height), (64, 64));
        assert_eq!(icon.data.len(), 64 * 64 * 4);
    }

    #[test]
    fn status_dot_is_painted_in_the_bottom_right_corner() {
        let mut icon = decode(include_bytes!("../../assets/icons/linux/64x64.png")).unwrap();
        let before = icon.data.clone();
        paint_dot(&mut icon, [0xFF, 0x00, 0x00]);
        // El centro del punto es rojo y opaco; la esquina superior izquierda no cambia.
        let i = ((52 * 64 + 52) * 4) as usize;
        assert_eq!(icon.data[i..i + 4], [0xFF, 0x00, 0x00, 0xFF]);
        assert_eq!(icon.data[..4], before[..4]);
    }

    #[test]
    fn garbage_is_not_an_icon() {
        assert!(decode(b"no soy un png").is_none());
    }
}
