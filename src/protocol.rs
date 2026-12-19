//! Mensajes del protocolo entre servidor y cliente.
//!
//! La codificación usa `bincode` (binaria, compacta). El framing en la red
//! lo gestiona el módulo `net`.

use serde::{Deserialize, Serialize};

/// Mensajes intercambiados entre servidor y cliente.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Message {
    /// Movimiento relativo del ratón en píxeles. `dx > 0` = derecha, `dy > 0` = abajo.
    MouseMove { dx: f64, dy: f64 },
    /// Botón pulsado o liberado. Índices: 0 izquierdo, 1 derecho, 2 central, 3 atrás, 4 adelante.
    MouseButton { button: u8, pressed: bool },
    /// Desplazamiento en "muescas". `dy > 0` = arriba, `dx > 0` = derecha.
    MouseScroll { dx: f64, dy: f64 },
    /// Tecla pulsada o liberada. `scan_code` es un keycode de Linux (evdev, p. ej. 30 = A, 103 = flecha arriba).
    Key { scan_code: u32, pressed: bool },
    /// Texto del portapapeles.
    ClipboardText(String),
    /// Imagen del portapapeles codificada en PNG (RGBA de 8 bits). Las dimensiones van en `u32`
    /// para que el formato sea igual en equipos de 32 y 64 bits.
    ClipboardImage {
        width: u32,
        height: u32,
        png: Vec<u8>,
    },
    /// Inicio de un archivo copiado en el portapapeles remoto. `id` identifica la transferencia.
    FileStart { id: u32, name: String, size: u64 },
    /// Trozo de datos de un archivo en curso.
    FileChunk { id: u32, data: Vec<u8> },
    /// Fin de un archivo: el receptor comprueba que llegaron todos los bytes anunciados.
    FileEnd { id: u32 },
    /// Fin del conjunto de archivos copiados. El receptor los deja en el portapapeles.
    FilesDone { count: u32 },
    /// El control del ratón/teclado pasa al cliente.
    SwitchToClient,
    /// El control vuelve al servidor.
    SwitchToServer,
    /// Comprobación de enlace.
    Ping,
    /// Respuesta a `Ping`.
    Pong,
    /// Bloquea la sesión del equipo que lo recibe.
    Lock,
    /// Primer mensaje del cliente: se presenta con el nombre de su equipo.
    Hello { name: String },
    /// El servidor no conoce a este cliente y espera que el usuario lo apruebe.
    PairPending,
    /// El servidor acepta al cliente: ya puede enviar y recibir entrada.
    PairAccepted,
    /// El servidor rechaza al cliente.
    PairRejected,
}

impl Message {
    /// `true` para los mensajes que transportan contenido del portapapeles (texto, imagen o archivos).
    pub fn is_clipboard(&self) -> bool {
        matches!(
            self,
            Message::ClipboardText(_)
                | Message::ClipboardImage { .. }
                | Message::FileStart { .. }
                | Message::FileChunk { .. }
                | Message::FileEnd { .. }
                | Message::FilesDone { .. }
        )
    }
}

/// Serializa un mensaje a bytes.
pub fn encode(msg: &Message) -> bincode::Result<Vec<u8>> {
    bincode::serialize(msg)
}

/// Deserializa un mensaje desde bytes.
pub fn decode(bytes: &[u8]) -> bincode::Result<Message> {
    bincode::deserialize(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(msg: Message) {
        let bytes = encode(&msg).expect("encode");
        let back = decode(&bytes).expect("decode");
        assert_eq!(msg, back);
    }

    #[test]
    fn roundtrip_mouse_move() {
        roundtrip(Message::MouseMove {
            dx: -3.5,
            dy: 12.25,
        });
    }

    #[test]
    fn roundtrip_mouse_button() {
        roundtrip(Message::MouseButton {
            button: 1,
            pressed: true,
        });
        roundtrip(Message::MouseButton {
            button: 255,
            pressed: false,
        });
    }

    #[test]
    fn roundtrip_mouse_scroll() {
        roundtrip(Message::MouseScroll {
            dx: 0.0,
            dy: -120.0,
        });
    }

    #[test]
    fn roundtrip_key() {
        roundtrip(Message::Key {
            scan_code: 0x1E,
            pressed: true,
        });
        roundtrip(Message::Key {
            scan_code: u32::MAX,
            pressed: false,
        });
    }

    #[test]
    fn roundtrip_clipboard_text_including_unicode() {
        roundtrip(Message::ClipboardText(String::new()));
        roundtrip(Message::ClipboardText("hola, мир, 🖱️".to_string()));
    }

    #[test]
    fn roundtrip_clipboard_image() {
        roundtrip(Message::ClipboardImage {
            width: 2,
            height: 1,
            png: vec![0x89, b'P', b'N', b'G'],
        });
    }

    #[test]
    fn roundtrip_control_messages() {
        roundtrip(Message::SwitchToClient);
        roundtrip(Message::SwitchToServer);
        roundtrip(Message::Ping);
        roundtrip(Message::Pong);
        roundtrip(Message::Lock);
        roundtrip(Message::Hello {
            name: "Laptop".into(),
        });
        roundtrip(Message::PairPending);
        roundtrip(Message::PairAccepted);
        roundtrip(Message::PairRejected);
    }

    #[test]
    fn float_values_keep_precision() {
        let msg = Message::MouseMove {
            dx: 0.1 + 0.2,
            dy: f64::MIN_POSITIVE,
        };
        let back = decode(&encode(&msg).unwrap()).unwrap();
        assert_eq!(msg, back);
    }

    #[test]
    fn decode_rejects_truncated_input() {
        let bytes = encode(&Message::Key {
            scan_code: 30,
            pressed: true,
        })
        .unwrap();
        assert!(decode(&bytes[..bytes.len() - 1]).is_err());
    }

    #[test]
    fn decode_rejects_unknown_variant_tag() {
        // bincode codifica el discriminante como u32 little-endian.
        let bytes = 999u32.to_le_bytes();
        assert!(decode(&bytes).is_err());
    }
}
