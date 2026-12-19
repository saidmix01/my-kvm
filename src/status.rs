//! Estado observable del servidor o del cliente, para la interfaz gráfica.
//!
//! El núcleo publica el estado con `tokio::sync::watch`, que nunca bloquea al
//! emisor, y la GUI lo lee sin esperar.

/// Estado de la conexión vista desde este equipo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// Sin cliente conectado (servidor) o sin servidor conectado (cliente).
    Disconnected,
    /// Conectado, pero a la espera de que el servidor apruebe a este equipo.
    Pairing,
    /// Conectado, sin que la entrada esté cruzando al otro equipo.
    Connected,
    /// La entrada se está enviando al otro equipo (servidor) o se recibe de él (cliente).
    ControllingRemote,
}

impl Status {
    /// Texto que muestra la interfaz.
    pub fn label(self) -> &'static str {
        use crate::i18n::pick;
        match self {
            Self::Disconnected => pick("Desconectado", "Disconnected"),
            Self::Pairing => pick("Esperando aprobación", "Waiting for approval"),
            Self::Connected => pick("Conectado", "Connected"),
            Self::ControllingRemote => pick("Controlando remoto", "Controlling remote"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_match_the_ui_text() {
        assert_eq!(Status::Disconnected.label(), "Desconectado");
        assert_eq!(Status::Pairing.label(), "Esperando aprobación");
        assert_eq!(Status::Connected.label(), "Conectado");
        assert_eq!(Status::ControllingRemote.label(), "Controlando remoto");
    }
}
