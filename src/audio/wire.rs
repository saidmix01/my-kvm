//! Formato en el cable del canal de audio.
//!
//! Toda la conexión va dentro de TLS (o de TCP plano si `--no-tls`), igual que el canal de control.
//!
//! Secuencia:
//! 1. Cada extremo envía un [`HELLO_LEN`]-byte `Hello` con su papel y el de la versión.
//! 2. Después, cada paquete de audio viaja como `[u32 BE longitud][u32 BE secuencia][Opus]`,
//!    donde `longitud` cuenta la secuencia y el payload.
//!
//! Las lecturas validan longitudes antes de reservar memoria: un par malicioso no puede pedir
//! un buffer arbitrario.

use std::io;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Identifica el protocolo de audio.
pub const MAGIC: [u8; 4] = *b"MKVA";
/// Versión del protocolo. Un cambio incompatible incrementa este número.
pub const VERSION: u8 = 1;
/// Bytes del `Hello`: magia, versión, papel y dos reservados a cero.
pub const HELLO_LEN: usize = 8;
/// Tamaño máximo de un paquete (cabecera de secuencia incluida). Un paquete Opus de 20 ms es
/// de unos pocos cientos de bytes; el límite está muy por encima.
pub const MAX_PACKET_LEN: usize = 64 * 1024;

/// Papel que desempeña un extremo en el flujo de audio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Peer {
    /// Captura el audio y lo envía.
    Source,
    /// Recibe el audio y lo reproduce.
    Sink,
}

impl Peer {
    fn to_byte(self) -> u8 {
        match self {
            Self::Source => 1,
            Self::Sink => 2,
        }
    }

    fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            1 => Some(Self::Source),
            2 => Some(Self::Sink),
            _ => None,
        }
    }

    /// Papel complementario: solo tiene sentido un origen con un destino.
    pub fn counterpart(self) -> Self {
        match self {
            Self::Source => Self::Sink,
            Self::Sink => Self::Source,
        }
    }
}

/// Codifica el `Hello` de este extremo.
pub fn encode_hello(role: Peer) -> [u8; HELLO_LEN] {
    let mut out = [0; HELLO_LEN];
    out[..4].copy_from_slice(&MAGIC);
    out[4] = VERSION;
    out[5] = role.to_byte();
    out
}

/// Valida el `Hello` del otro extremo y devuelve su papel.
pub fn decode_hello(bytes: &[u8; HELLO_LEN]) -> io::Result<Peer> {
    if bytes[..4] != MAGIC {
        return Err(invalid("el par no habla el protocolo de audio de my-kvm"));
    }
    if bytes[4] != VERSION {
        return Err(invalid(format!(
            "versión de audio {} no soportada (esta app usa {VERSION})",
            bytes[4]
        )));
    }
    Peer::from_byte(bytes[5]).ok_or_else(|| invalid("papel de audio desconocido"))
}

/// Un paquete de audio ya codificado con Opus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    pub seq: u32,
    pub payload: Vec<u8>,
}

/// Escribe el `Hello` y lo deja en el cable.
pub async fn write_hello<W>(writer: &mut W, role: Peer) -> io::Result<()>
where
    W: AsyncWrite + Unpin,
{
    writer.write_all(&encode_hello(role)).await?;
    writer.flush().await
}

/// Lee y valida el `Hello` del otro extremo.
pub async fn read_hello<R>(reader: &mut R) -> io::Result<Peer>
where
    R: AsyncRead + Unpin,
{
    let mut bytes = [0; HELLO_LEN];
    reader.read_exact(&mut bytes).await?;
    decode_hello(&bytes)
}

/// Escribe un paquete con su prefijo de longitud.
pub async fn write_packet<W>(writer: &mut W, packet: &Packet) -> io::Result<()>
where
    W: AsyncWrite + Unpin,
{
    let body_len = 4 + packet.payload.len();
    if body_len > MAX_PACKET_LEN {
        return Err(invalid("paquete de audio demasiado grande"));
    }
    let mut frame = Vec::with_capacity(4 + body_len);
    frame.extend_from_slice(&(body_len as u32).to_be_bytes());
    frame.extend_from_slice(&packet.seq.to_be_bytes());
    frame.extend_from_slice(&packet.payload);
    // Un único `write_all` para que prefijo y datos salgan juntos.
    writer.write_all(&frame).await?;
    writer.flush().await
}

/// Lee un paquete. Devuelve `UnexpectedEof` si el par cierra la conexión.
pub async fn read_packet<R>(reader: &mut R) -> io::Result<Packet>
where
    R: AsyncRead + Unpin,
{
    let mut len = [0; 4];
    reader.read_exact(&mut len).await?;
    let body_len = u32::from_be_bytes(len) as usize;
    if !(4..=MAX_PACKET_LEN).contains(&body_len) {
        return Err(invalid(format!("longitud de paquete inválida: {body_len}")));
    }
    let mut body = vec![0; body_len];
    reader.read_exact(&mut body).await?;
    let seq = u32::from_be_bytes([body[0], body[1], body[2], body[3]]);
    body.drain(..4);
    Ok(Packet { seq, payload: body })
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_roundtrip_keeps_the_role() {
        for role in [Peer::Source, Peer::Sink] {
            assert_eq!(decode_hello(&encode_hello(role)).unwrap(), role);
        }
    }

    #[test]
    fn hello_rejects_foreign_magic_and_versions() {
        let mut bytes = encode_hello(Peer::Source);
        bytes[0] = b'X';
        assert!(decode_hello(&bytes).is_err());

        let mut bytes = encode_hello(Peer::Source);
        bytes[4] = VERSION + 1;
        assert!(decode_hello(&bytes).is_err());

        let mut bytes = encode_hello(Peer::Source);
        bytes[5] = 9;
        assert!(decode_hello(&bytes).is_err());
    }

    #[test]
    fn counterpart_is_an_involution() {
        assert_eq!(Peer::Source.counterpart(), Peer::Sink);
        assert_eq!(Peer::Sink.counterpart().counterpart(), Peer::Sink);
    }

    #[tokio::test]
    async fn packets_roundtrip_in_order() {
        let (mut a, mut b) = tokio::io::duplex(4096);
        let sent = vec![
            Packet {
                seq: 0,
                payload: vec![1, 2, 3],
            },
            Packet {
                seq: u32::MAX,
                payload: vec![],
            },
            Packet {
                seq: 7,
                payload: vec![9; 300],
            },
        ];
        for packet in &sent {
            write_packet(&mut a, packet).await.unwrap();
        }
        for expected in &sent {
            assert_eq!(&read_packet(&mut b).await.unwrap(), expected);
        }
    }

    #[tokio::test]
    async fn read_packet_rejects_impossible_lengths() {
        let (mut a, mut b) = tokio::io::duplex(64);
        a.write_all(&2u32.to_be_bytes()).await.unwrap();
        let err = read_packet(&mut b).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[tokio::test]
    async fn read_packet_reports_eof_when_peer_closes() {
        let (a, mut b) = tokio::io::duplex(64);
        drop(a);
        let err = read_packet(&mut b).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    }
}
