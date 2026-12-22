//! Cifrado TLS opcional del canal servidor↔cliente.
//!
//! - **Servidor**: usa el certificado de `--cert`/`--key`. Si no se indican, genera
//!   uno autofirmado en memoria. Si se indican rutas que no existen, genera el par
//!   y lo guarda ahí para que la huella sea estable entre arranques.
//! - **Cliente**: verifica el certificado por su huella SHA-256 (`--fingerprint`).
//!   `--insecure` desactiva la comprobación; solo para pruebas rápidas.
//!
//! El cliente también presenta un certificado propio (TLS mutuo). El servidor lo acepta sin más
//! en el handshake y obtiene su huella con [`first_fingerprint`]; la decisión de fiarse de ese
//! cliente la toma la aplicación (ver `trust`), no la capa TLS.
//!
//! Solo TLS 1.3 y el proveedor criptográfico `ring`. Las firmas del handshake se
//! verifican siempre: aunque la huella coincida, quien presenta el certificado
//! debe poseer su clave privada.

use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use rustls::{
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider},
    pki_types::{
        pem::PemObject, CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime,
    },
    server::danger::{ClientCertVerified, ClientCertVerifier},
    version::TLS13,
    ClientConfig, DigitallySignedStruct, DistinguishedName, ServerConfig, SignatureScheme,
};
use sha2::{Digest, Sha256};
use tokio_rustls::{TlsAcceptor, TlsConnector};
use tracing::{info, warn};

use crate::config::Trust;

/// Error genérico de configuración TLS.
pub type TlsError = Box<dyn std::error::Error + Send + Sync>;

/// Rutas `(certificado, clave)` indicadas con `--cert` y `--key`.
pub type CertPaths = (PathBuf, PathBuf);

/// Huella SHA-256 del certificado en DER.
pub fn fingerprint(der: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(der);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// Huella del primer certificado de una cadena, si la hay. Sirve para identificar al par
/// tras el handshake (`peer_certificates()`).
pub fn first_fingerprint(certs: Option<&[CertificateDer<'_>]>) -> Option<[u8; 32]> {
    certs
        .and_then(<[_]>::first)
        .map(|cert| fingerprint(cert.as_ref()))
}

/// Formato legible: `AB:CD:…` (32 bytes en hexadecimal mayúscula).
pub fn format_fingerprint(fp: &[u8; 32]) -> String {
    fp.iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// Proveedor `ring`. Está marcado como obsoleto solo por falta de algoritmos post-cuánticos;
/// la alternativa (`aws-lc-rs`) exige cmake y NASM para compilar en Windows, así que se mantiene `ring`.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

struct Generated {
    cert: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
    cert_pem: String,
    key_pem: String,
}

fn generate() -> Result<Generated, TlsError> {
    let certified = rcgen::generate_simple_self_signed(vec!["my-kvm".to_string()])?;
    let key_pem = certified.signing_key.serialize_pem();
    let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(
        certified.signing_key.serialize_der(),
    ));
    Ok(Generated {
        cert: certified.cert.der().clone(),
        key,
        cert_pem: certified.cert.pem(),
        key_pem,
    })
}

/// Escribe la clave privada con permisos restrictivos en Unix. El archivo nace con modo 0600, así
/// que nunca es legible por otros usuarios, ni siquiera por un instante.
fn write_private_key(path: &Path, pem: &str) -> io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(pem.as_bytes())?;
    file.flush()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Por si el archivo ya existía con permisos más abiertos (`mode` solo aplica al crearlo).
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// Obtiene la identidad del servidor según las rutas indicadas.
fn identity(
    paths: Option<&CertPaths>,
) -> Result<(CertificateDer<'static>, PrivateKeyDer<'static>), TlsError> {
    let Some((cert_path, key_path)) = paths else {
        warn!("certificado autofirmado generado en memoria: la huella cambia en cada arranque (usa --cert y --key para fijarla)");
        let g = generate()?;
        return Ok((g.cert, g.key));
    };

    match (cert_path.exists(), key_path.exists()) {
        (true, true) => Ok((
            CertificateDer::from_pem_file(cert_path)?,
            PrivateKeyDer::from_pem_file(key_path)?,
        )),
        (false, false) => {
            let g = generate()?;
            std::fs::write(cert_path, &g.cert_pem)?;
            write_private_key(key_path, &g.key_pem)?;
            info!(cert = %cert_path.display(), key = %key_path.display(), "certificado autofirmado generado");
            Ok((g.cert, g.key))
        }
        _ => Err(format!(
            "--cert y --key deben existir los dos, o no existir ninguno (se generan): {} / {}",
            cert_path.display(),
            key_path.display()
        )
        .into()),
    }
}

/// Acceptor TLS del servidor y huella de su certificado.
pub fn server_acceptor(paths: Option<&CertPaths>) -> Result<(TlsAcceptor, [u8; 32]), TlsError> {
    let (cert, key) = identity(paths)?;
    let fp = fingerprint(cert.as_ref());
    let provider = provider();
    let config = ServerConfig::builder_with_provider(Arc::clone(&provider))
        .with_protocol_versions(&[&TLS13])?
        .with_client_cert_verifier(Arc::new(AnyClientCert { provider }))
        .with_single_cert(vec![cert], key)?;
    Ok((TlsAcceptor::from(Arc::new(config)), fp))
}

/// Conector TLS del cliente y huella de su propia identidad.
#[derive(Clone)]
pub struct ClientTls {
    pub connector: TlsConnector,
    /// Huella del certificado de este cliente: así lo reconoce el servidor.
    pub fingerprint: [u8; 32],
}

/// Conector TLS del cliente según la confianza configurada. `identity` indica dónde guardar el
/// certificado propio (se crea si no existe); sin rutas se usa uno temporal.
pub fn client_connector(
    trust: &Trust,
    identity_paths: Option<&CertPaths>,
) -> Result<ClientTls, TlsError> {
    let (cert, key) = identity(identity_paths)?;
    let own_fingerprint = fingerprint(cert.as_ref());
    let provider = provider();
    let pin = match trust {
        Trust::Fingerprint(fp) => Some(*fp),
        Trust::Insecure => None,
    };
    let verifier = Arc::new(PinnedVerifier {
        pin,
        provider: Arc::clone(&provider),
    });
    let config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_auth_cert(vec![cert], key)?;
    Ok(ClientTls {
        connector: TlsConnector::from(Arc::new(config)),
        fingerprint: own_fingerprint,
    })
}

/// Verificador de clientes: exige que presenten un certificado y que firmen el handshake con su
/// clave, pero no decide si se fía de ellos. Eso lo hace la aplicación con la huella.
#[derive(Debug)]
struct AnyClientCert {
    provider: Arc<CryptoProvider>,
}

impl ClientCertVerifier for AnyClientCert {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Verificador de certificado por huella. Sin huella (`--insecure`) acepta cualquier certificado,
/// pero sigue verificando la firma del handshake.
#[derive(Debug)]
struct PinnedVerifier {
    pin: Option<[u8; 32]>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PinnedVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        match self.pin {
            None => Ok(ServerCertVerified::assertion()),
            Some(pin) if fingerprint(end_entity.as_ref()) == pin => {
                Ok(ServerCertVerified::assertion())
            }
            Some(_) => Err(rustls::Error::General(
                "la huella del certificado no coincide con --fingerprint".into(),
            )),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
    };

    use super::*;

    /// Handshake real sobre loopback y un intercambio de 5 bytes en cada sentido.
    async fn exchange(acceptor: TlsAcceptor, client: &ClientTls) -> Result<(), TlsError> {
        let connector = &client.connector;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await?;
            let mut tls = acceptor.accept(tcp).await?;
            let mut buf = [0u8; 5];
            tls.read_exact(&mut buf).await?;
            tls.write_all(&buf).await?;
            Ok::<(), io::Error>(())
        });

        let tcp = TcpStream::connect(addr).await?;
        let mut tls = connector
            .connect(ServerName::try_from("my-kvm")?, tcp)
            .await?;
        tls.write_all(b"hola!").await?;
        let mut buf = [0u8; 5];
        tls.read_exact(&mut buf).await?;
        assert_eq!(&buf, b"hola!");
        server.await??;
        Ok(())
    }

    #[tokio::test]
    async fn pinned_fingerprint_connects() {
        let (acceptor, fp) = server_acceptor(None).unwrap();
        let client = client_connector(&Trust::Fingerprint(fp), None).unwrap();
        exchange(acceptor, &client).await.unwrap();
    }

    #[tokio::test]
    async fn wrong_fingerprint_is_rejected() {
        let (acceptor, mut fp) = server_acceptor(None).unwrap();
        fp[0] ^= 0xFF;
        let client = client_connector(&Trust::Fingerprint(fp), None).unwrap();
        assert!(exchange(acceptor, &client).await.is_err());
    }

    #[tokio::test]
    async fn insecure_mode_accepts_any_certificate() {
        let (acceptor, _) = server_acceptor(None).unwrap();
        let client = client_connector(&Trust::Insecure, None).unwrap();
        exchange(acceptor, &client).await.unwrap();
    }

    #[tokio::test]
    async fn server_learns_the_client_fingerprint() {
        let (acceptor, server_fp) = server_acceptor(None).unwrap();
        let client = client_connector(&Trust::Fingerprint(server_fp), None).unwrap();
        let expected = client.fingerprint;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let tls = acceptor.accept(tcp).await.unwrap();
            first_fingerprint(tls.get_ref().1.peer_certificates())
        });

        let tcp = TcpStream::connect(addr).await.unwrap();
        let _tls = client
            .connector
            .connect(ServerName::try_from("my-kvm").unwrap(), tcp)
            .await
            .unwrap();
        assert_eq!(server.await.unwrap(), Some(expected));
    }

    #[test]
    fn client_identity_is_stable_when_saved() {
        let dir = std::env::temp_dir().join(format!("my-kvm-tls-id-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = (dir.join("client_cert.pem"), dir.join("client_key.pem"));
        let first = client_connector(&Trust::Insecure, Some(&paths))
            .unwrap()
            .fingerprint;
        let second = client_connector(&Trust::Insecure, Some(&paths))
            .unwrap()
            .fingerprint;
        assert_eq!(first, second);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn saved_certificate_keeps_its_fingerprint_across_starts() {
        let dir = std::env::temp_dir().join(format!("my-kvm-tls-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = (dir.join("cert.pem"), dir.join("key.pem"));

        let (_, first) = server_acceptor(Some(&paths)).unwrap();
        assert!(paths.0.exists() && paths.1.exists());
        let (_, second) = server_acceptor(Some(&paths)).unwrap();
        assert_eq!(first, second);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn fingerprint_format_is_colon_separated_hex() {
        let text = format_fingerprint(&[0xAB; 32]);
        assert!(text.starts_with("AB:AB:"));
        assert_eq!(text.len(), 32 * 3 - 1);
    }
}
