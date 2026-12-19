//! Framing de mensajes sobre TCP.
//!
//! Cada mensaje viaja como: `[u32 longitud, big-endian][payload bincode]`.
//! La longitud se limita a `MAX_FRAME_LEN` para no reservar memoria sin control
//! ante datos corruptos o maliciosos.

use std::io;

use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
    task::JoinHandle,
};

use crate::protocol::{self, Message};

/// Tamaño máximo de un payload (16 MiB). Holgado para portapapeles de texto.
pub const MAX_FRAME_LEN: u32 = 16 * 1024 * 1024;

/// Conexión ya establecida: TCP plano o TLS sobre TCP. El resto del programa no distingue.
pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

pub type BoxedStream = Box<dyn Stream>;

/// Tarea que se aborta al soltarla. Evita dejar tareas vivas si quien las lanzó termina antes.
pub struct AbortOnDrop(pub JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Desactiva el algoritmo de Nagle: los eventos de ratón deben salir al instante.
pub fn configure_stream(stream: &TcpStream) -> io::Result<()> {
    stream.set_nodelay(true)
}

/// Escribe un mensaje con prefijo de longitud.
pub async fn write_message<W>(writer: &mut W, msg: &Message) -> io::Result<()>
where
    W: AsyncWrite + Unpin,
{
    let payload =
        protocol::encode(msg).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let len = u32::try_from(payload.len())
        .ok()
        .filter(|&len| len <= MAX_FRAME_LEN)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "mensaje demasiado grande"))?;

    // Un único write para que el prefijo y el payload vayan en el mismo paquete.
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&len.to_be_bytes());
    frame.extend_from_slice(&payload);

    writer.write_all(&frame).await?;
    writer.flush().await?;
    // El emisor de archivos espera a que la red vacíe lo encolado: ver `clipboard::note_written`.
    if let Message::FileChunk { data, .. } = msg {
        crate::clipboard::note_written(data.len());
    }
    Ok(())
}

/// Lee un mensaje con prefijo de longitud.
///
/// Devuelve `ErrorKind::UnexpectedEof` si el par cierra la conexión.
pub async fn read_message<R>(reader: &mut R) -> io::Result<Message>
where
    R: AsyncRead + Unpin,
{
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf);

    if len > MAX_FRAME_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame de {len} bytes supera el máximo de {MAX_FRAME_LEN}"),
        ));
    }

    let mut payload = vec![0u8; len as usize];
    reader.read_exact(&mut payload).await?;

    protocol::decode(&payload).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    #[tokio::test]
    async fn roundtrip_several_messages_in_order() {
        let (mut a, mut b) = duplex(4096);
        let sent = vec![
            Message::Ping,
            Message::MouseMove { dx: 1.5, dy: -2.0 },
            Message::ClipboardText("hola".into()),
            Message::Pong,
        ];

        for msg in &sent {
            write_message(&mut a, msg).await.unwrap();
        }
        for expected in &sent {
            assert_eq!(&read_message(&mut b).await.unwrap(), expected);
        }
    }

    #[tokio::test]
    async fn frame_prefix_is_big_endian_length_of_payload() {
        let (mut a, mut b) = duplex(4096);
        write_message(&mut a, &Message::Ping).await.unwrap();
        drop(a);

        let mut raw = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut b, &mut raw)
            .await
            .unwrap();
        let payload = protocol::encode(&Message::Ping).unwrap();
        assert_eq!(&raw[..4], &(payload.len() as u32).to_be_bytes());
        assert_eq!(&raw[4..], payload.as_slice());
    }

    #[tokio::test]
    async fn rejects_frame_larger_than_limit() {
        let (mut a, mut b) = duplex(64);
        a.write_all(&(MAX_FRAME_LEN + 1).to_be_bytes())
            .await
            .unwrap();

        let err = read_message(&mut b).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[tokio::test]
    async fn reports_eof_when_peer_closes() {
        let (a, mut b) = duplex(64);
        drop(a);

        let err = read_message(&mut b).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[tokio::test]
    async fn rejects_corrupt_payload() {
        let (mut a, mut b) = duplex(64);
        // Longitud 4 y payload con un discriminante inexistente.
        a.write_all(&4u32.to_be_bytes()).await.unwrap();
        a.write_all(&999u32.to_le_bytes()).await.unwrap();

        let err = read_message(&mut b).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }
}
