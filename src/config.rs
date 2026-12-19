//! Configuración: flags de CLI y, opcionalmente, un archivo `config.toml`.
//!
//! Prioridad: flags de CLI > archivo TOML > valores por defecto.
//! Las flags booleanas (`--no-tls`, `--insecure`) solo pueden activarse; si el
//! archivo las pone a `true`, la CLI no las desactiva.

use std::{
    fmt,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::PathBuf,
};

use clap::{Parser, ValueEnum};
use serde::{Deserialize, Serialize};

use crate::audio;

/// Puerto por defecto del servidor.
pub const DEFAULT_PORT: u16 = 24800;
/// Dirección de escucha por defecto del servidor.
pub const DEFAULT_BIND: SocketAddr =
    SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), DEFAULT_PORT);

/// Rutas `(certificado, clave)` del servidor.
pub type CertPaths = (PathBuf, PathBuf);

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Server,
    Client,
}

/// Borde del servidor en el que se encuentra el cliente.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

/// Cómo confía el cliente en el certificado del servidor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trust {
    /// Huella SHA-256 esperada del certificado.
    Fingerprint([u8; 32]),
    /// Sin verificación (solo pruebas en LAN).
    Insecure,
}

/// Argumentos de línea de comandos.
#[derive(Debug, Parser)]
#[command(
    name = "my-kvm",
    version,
    about = "Comparte ratón y teclado por red local"
)]
pub struct Cli {
    /// Archivo TOML opcional con la configuración base
    #[arg(long, short)]
    pub config: Option<PathBuf>,

    /// Modo de ejecución
    #[arg(long, value_enum)]
    pub mode: Option<Mode>,

    /// Dirección de escucha del servidor (solo modo server)
    #[arg(long)]
    pub bind: Option<SocketAddr>,

    /// Dirección del servidor a la que conectar (solo modo client)
    #[arg(long)]
    pub connect: Option<SocketAddr>,

    /// Borde: en el servidor, el lado donde está el cliente; en el cliente,
    /// su borde de retorno (el opuesto al del servidor)
    #[arg(long, value_enum)]
    pub edge: Option<Edge>,

    /// Solo sincroniza el portapapeles: el cursor no pasa al otro equipo (solo server)
    #[arg(long)]
    pub clipboard_only: bool,

    /// Abre la interfaz gráfica (también se abre si se ejecuta sin argumentos)
    #[arg(long)]
    pub gui: bool,

    /// Desactiva TLS (depuración local; debe coincidir en ambos lados)
    #[arg(long)]
    pub no_tls: bool,

    /// Certificado PEM del servidor (solo server; con --key)
    #[arg(long)]
    pub cert: Option<PathBuf>,

    /// Clave privada PEM del servidor (solo server; con --cert)
    #[arg(long)]
    pub key: Option<PathBuf>,

    /// Huella SHA-256 del certificado del servidor (solo client), p. ej. AB:CD:…
    #[arg(long)]
    pub fingerprint: Option<String>,

    /// No verificar el certificado del servidor. Solo para pruebas rápidas en LAN (solo client)
    #[arg(long)]
    pub insecure: bool,

    /// Compartir audio: `send` envía lo que suena en este equipo; `receive` lo reproduce aquí
    #[arg(long, value_enum)]
    pub audio: Option<audio::Role>,

    /// Puerto TCP del canal de audio (por defecto 24802)
    #[arg(long)]
    pub audio_port: Option<u16>,

    /// Dispositivo de entrada a capturar para `--audio send` (macOS y Linux, p. ej. «BlackHole 2ch»)
    #[arg(long)]
    pub audio_device: Option<String>,
}

/// Contenido del archivo TOML. Todos los campos son opcionales.
#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct FileConfig {
    pub mode: Option<Mode>,
    pub bind: Option<SocketAddr>,
    pub connect: Option<SocketAddr>,
    pub edge: Option<Edge>,
    pub no_tls: Option<bool>,
    pub clipboard_only: Option<bool>,
    pub cert: Option<PathBuf>,
    pub key: Option<PathBuf>,
    pub fingerprint: Option<String>,
    pub insecure: Option<bool>,
    pub audio: Option<audio::Role>,
    pub audio_port: Option<u16>,
    pub audio_device: Option<String>,
}

/// Seguridad del servidor.
#[derive(Debug, Clone, PartialEq)]
pub enum ServerTls {
    Disabled,
    /// `cert: None` genera un certificado autofirmado en memoria.
    Enabled {
        cert: Option<CertPaths>,
    },
}

/// Seguridad del cliente.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ClientTls {
    Disabled,
    Enabled(Trust),
}

/// Configuración final y validada. Cada modo tiene solo los campos que usa.
#[derive(Debug, Clone, PartialEq)]
pub enum Settings {
    Server {
        bind: SocketAddr,
        edge: Edge,
        tls: ServerTls,
        /// No cede el control al cliente; solo se sincroniza el portapapeles.
        clipboard_only: bool,
        audio: audio::Config,
    },
    Client {
        connect: SocketAddr,
        edge: Edge,
        tls: ClientTls,
        audio: audio::Config,
    },
}

#[derive(Debug)]
pub enum ConfigError {
    /// No se pudo leer el archivo indicado.
    ReadFile(PathBuf, std::io::Error),
    /// El archivo TOML no es válido.
    ParseFile(toml::de::Error),
    /// Falta el modo y no está en CLI ni en el archivo.
    MissingMode,
    /// Falta un valor obligatorio para el modo elegido.
    Missing(&'static str),
    /// Se ha indicado un valor que no aplica al modo elegido.
    NotApplicable(&'static str),
    /// La huella no tiene 32 bytes en hexadecimal.
    InvalidFingerprint(String),
    /// Dos opciones que no pueden usarse a la vez.
    Conflict(&'static str),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReadFile(path, e) => write!(f, "no se puede leer {}: {e}", path.display()),
            Self::ParseFile(e) => write!(f, "config.toml inválido: {e}"),
            Self::MissingMode => write!(f, "falta el modo: usa --mode server|client"),
            Self::Missing(what) => write!(f, "falta {what}"),
            Self::NotApplicable(what) => write!(f, "{what} no aplica a este modo"),
            Self::InvalidFingerprint(text) => {
                write!(
                    f,
                    "huella inválida {text:?}: deben ser 32 bytes en hex (AB:CD:…)"
                )
            }
            Self::Conflict(what) => write!(f, "{what}"),
        }
    }
}

impl std::error::Error for ConfigError {}

/// Lee una huella SHA-256 en hex, con o sin `:` entre bytes.
pub fn parse_fingerprint(text: &str) -> Option<[u8; 32]> {
    let hex: String = text.chars().filter(|c| *c != ':').collect();
    if hex.len() != 64 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

impl Settings {
    /// Carga el archivo indicado con `--config` (si existe) y combina todo.
    pub fn load(cli: &Cli) -> Result<Self, ConfigError> {
        let file = match &cli.config {
            Some(path) => {
                let text = std::fs::read_to_string(path)
                    .map_err(|e| ConfigError::ReadFile(path.clone(), e))?;
                toml::from_str::<FileConfig>(&text).map_err(ConfigError::ParseFile)?
            }
            None => FileConfig::default(),
        };
        Self::resolve(cli, file)
    }

    /// Combina CLI y archivo (CLI gana) y valida el resultado.
    pub fn resolve(cli: &Cli, file: FileConfig) -> Result<Self, ConfigError> {
        let mode = cli.mode.or(file.mode).ok_or(ConfigError::MissingMode)?;
        let bind = cli.bind.or(file.bind);
        let connect = cli.connect.or(file.connect);
        let edge = cli.edge.or(file.edge);
        let no_tls = cli.no_tls || file.no_tls.unwrap_or(false);
        let cert = cli.cert.clone().or(file.cert);
        let key = cli.key.clone().or(file.key);
        let fingerprint = cli.fingerprint.clone().or(file.fingerprint);
        let insecure = cli.insecure || file.insecure.unwrap_or(false);
        let clipboard_only = cli.clipboard_only || file.clipboard_only.unwrap_or(false);
        let audio_role = cli.audio.or(file.audio).unwrap_or_default();
        let audio_port = cli
            .audio_port
            .or(file.audio_port)
            .unwrap_or(audio::DEFAULT_PORT);
        let audio_device = cli.audio_device.clone().or(file.audio_device.clone());
        if audio_port == 0 {
            return Err(ConfigError::Conflict(
                "--audio-port debe estar entre 1 y 65535",
            ));
        }
        let audio_config = |control_port: Option<u16>| -> Result<audio::Config, ConfigError> {
            if control_port == Some(audio_port) && audio_role != audio::Role::Off {
                return Err(ConfigError::Conflict(
                    "--audio-port no puede ser el mismo puerto que el de control",
                ));
            }
            Ok(audio::Config {
                role: audio_role,
                port: audio_port,
                device: audio_device.clone(),
            })
        };

        match mode {
            Mode::Server => {
                if connect.is_some() {
                    return Err(ConfigError::NotApplicable("--connect"));
                }
                if fingerprint.is_some() {
                    return Err(ConfigError::NotApplicable("--fingerprint"));
                }
                if insecure {
                    return Err(ConfigError::NotApplicable("--insecure"));
                }
                let tls = if no_tls {
                    if cert.is_some() || key.is_some() {
                        return Err(ConfigError::NotApplicable("--cert/--key con --no-tls"));
                    }
                    ServerTls::Disabled
                } else {
                    let paths = match (cert, key) {
                        (None, None) => None,
                        (Some(c), Some(k)) => Some((c, k)),
                        _ => return Err(ConfigError::Missing("--cert y --key juntos")),
                    };
                    ServerTls::Enabled { cert: paths }
                };
                let bind = bind.unwrap_or(DEFAULT_BIND);
                Ok(Self::Server {
                    bind,
                    edge: edge.ok_or(ConfigError::Missing("--edge left|right|top|bottom"))?,
                    tls,
                    clipboard_only,
                    audio: audio_config(Some(bind.port()))?,
                })
            }
            Mode::Client => {
                if clipboard_only {
                    return Err(ConfigError::NotApplicable("--clipboard-only"));
                }
                if bind.is_some() {
                    return Err(ConfigError::NotApplicable("--bind"));
                }
                if cert.is_some() || key.is_some() {
                    return Err(ConfigError::NotApplicable("--cert/--key"));
                }
                let connect = connect.ok_or(ConfigError::Missing("--connect <ip:puerto>"))?;
                let edge = edge.ok_or(ConfigError::Missing(
                    "--edge de retorno: left|right|top|bottom",
                ))?;
                let tls = if no_tls {
                    if fingerprint.is_some() || insecure {
                        return Err(ConfigError::NotApplicable(
                            "--fingerprint/--insecure con --no-tls",
                        ));
                    }
                    ClientTls::Disabled
                } else {
                    match (fingerprint, insecure) {
                        (Some(_), true) => {
                            return Err(ConfigError::Conflict(
                                "usa --fingerprint o --insecure, no ambos",
                            ));
                        }
                        (Some(text), false) => {
                            let fp = parse_fingerprint(&text)
                                .ok_or(ConfigError::InvalidFingerprint(text))?;
                            ClientTls::Enabled(Trust::Fingerprint(fp))
                        }
                        (None, true) => ClientTls::Enabled(Trust::Insecure),
                        (None, false) => {
                            return Err(ConfigError::Missing(
                                "--fingerprint <SHA-256> (o --insecure para pruebas, o --no-tls)",
                            ));
                        }
                    }
                };
                Ok(Self::Client {
                    audio: audio_config(None)?,
                    connect,
                    edge,
                    tls,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FP_TEXT: &str = "AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB:AB";

    fn cli(args: &[&str]) -> Cli {
        Cli::try_parse_from(std::iter::once("my-kvm").chain(args.iter().copied())).unwrap()
    }

    fn file(text: &str) -> FileConfig {
        toml::from_str(text).unwrap()
    }

    #[test]
    fn server_uses_default_bind_and_tls_when_not_given() {
        let s = Settings::resolve(
            &cli(&["--mode", "server", "--edge", "right"]),
            FileConfig::default(),
        )
        .unwrap();
        assert_eq!(
            s,
            Settings::Server {
                bind: DEFAULT_BIND,
                edge: Edge::Right,
                tls: ServerTls::Enabled { cert: None },
                clipboard_only: false,
                audio: audio::Config::default(),
            }
        );
    }

    #[test]
    fn client_requires_connect() {
        let err = Settings::resolve(
            &cli(&["--mode", "client", "--edge", "left", "--insecure"]),
            FileConfig::default(),
        )
        .unwrap_err();
        assert!(matches!(err, ConfigError::Missing("--connect <ip:puerto>")));
    }

    #[test]
    fn client_requires_return_edge() {
        let err = Settings::resolve(
            &cli(&[
                "--mode",
                "client",
                "--connect",
                "10.0.0.2:24800",
                "--insecure",
            ]),
            FileConfig::default(),
        )
        .unwrap_err();
        assert!(matches!(err, ConfigError::Missing(_)));
    }

    #[test]
    fn client_requires_trust_when_tls_is_on() {
        let err = Settings::resolve(
            &cli(&[
                "--mode",
                "client",
                "--connect",
                "10.0.0.2:24800",
                "--edge",
                "left",
            ]),
            FileConfig::default(),
        )
        .unwrap_err();
        assert!(matches!(err, ConfigError::Missing(m) if m.contains("fingerprint")));
    }

    #[test]
    fn server_requires_edge() {
        let err =
            Settings::resolve(&cli(&["--mode", "server"]), FileConfig::default()).unwrap_err();
        assert!(matches!(err, ConfigError::Missing(_)));
    }

    #[test]
    fn missing_mode_is_an_error() {
        let err = Settings::resolve(
            &cli(&["--connect", "192.168.1.10:4242"]),
            FileConfig::default(),
        )
        .unwrap_err();
        assert!(matches!(err, ConfigError::MissingMode));
    }

    #[test]
    fn server_rejects_connect_and_client_rejects_bind() {
        let err = Settings::resolve(
            &cli(&[
                "--mode",
                "server",
                "--edge",
                "left",
                "--connect",
                "10.0.0.2:4242",
            ]),
            FileConfig::default(),
        )
        .unwrap_err();
        assert!(matches!(err, ConfigError::NotApplicable("--connect")));

        let err = Settings::resolve(
            &cli(&[
                "--mode",
                "client",
                "--connect",
                "10.0.0.2:4242",
                "--edge",
                "left",
                "--insecure",
                "--bind",
                "0.0.0.0:4242",
            ]),
            FileConfig::default(),
        )
        .unwrap_err();
        assert!(matches!(err, ConfigError::NotApplicable("--bind")));
    }

    #[test]
    fn client_accepts_fingerprint() {
        let s = Settings::resolve(
            &cli(&[
                "--mode",
                "client",
                "--connect",
                "10.0.0.2:24800",
                "--edge",
                "left",
                "--fingerprint",
                FP_TEXT,
            ]),
            FileConfig::default(),
        )
        .unwrap();
        assert_eq!(
            s,
            Settings::Client {
                connect: "10.0.0.2:24800".parse().unwrap(),
                edge: Edge::Left,
                tls: ClientTls::Enabled(Trust::Fingerprint([0xAB; 32])),
                audio: audio::Config::default(),
            }
        );
    }

    #[test]
    fn client_rejects_invalid_fingerprint() {
        let err = Settings::resolve(
            &cli(&[
                "--mode",
                "client",
                "--connect",
                "10.0.0.2:24800",
                "--edge",
                "left",
                "--fingerprint",
                "xyz",
            ]),
            FileConfig::default(),
        )
        .unwrap_err();
        assert!(matches!(err, ConfigError::InvalidFingerprint(_)));
    }

    #[test]
    fn fingerprint_and_insecure_conflict() {
        let err = Settings::resolve(
            &cli(&[
                "--mode",
                "client",
                "--connect",
                "10.0.0.2:24800",
                "--edge",
                "left",
                "--fingerprint",
                FP_TEXT,
                "--insecure",
            ]),
            FileConfig::default(),
        )
        .unwrap_err();
        assert!(matches!(err, ConfigError::Conflict(_)));
    }

    #[test]
    fn no_tls_disables_tls_on_both_sides() {
        let s = Settings::resolve(
            &cli(&["--mode", "server", "--edge", "right", "--no-tls"]),
            FileConfig::default(),
        )
        .unwrap();
        assert!(matches!(
            s,
            Settings::Server {
                tls: ServerTls::Disabled,
                ..
            }
        ));

        let s = Settings::resolve(
            &cli(&[
                "--mode",
                "client",
                "--connect",
                "10.0.0.2:24800",
                "--edge",
                "left",
                "--no-tls",
            ]),
            FileConfig::default(),
        )
        .unwrap();
        assert!(matches!(
            s,
            Settings::Client {
                tls: ClientTls::Disabled,
                ..
            }
        ));
    }

    #[test]
    fn no_tls_rejects_tls_options() {
        let err = Settings::resolve(
            &cli(&[
                "--mode", "server", "--edge", "right", "--no-tls", "--cert", "c.pem", "--key",
                "k.pem",
            ]),
            FileConfig::default(),
        )
        .unwrap_err();
        assert!(matches!(err, ConfigError::NotApplicable(_)));

        let err = Settings::resolve(
            &cli(&[
                "--mode",
                "client",
                "--connect",
                "10.0.0.2:24800",
                "--edge",
                "left",
                "--no-tls",
                "--insecure",
            ]),
            FileConfig::default(),
        )
        .unwrap_err();
        assert!(matches!(err, ConfigError::NotApplicable(_)));
    }

    #[test]
    fn cert_requires_key() {
        let err = Settings::resolve(
            &cli(&["--mode", "server", "--edge", "right", "--cert", "c.pem"]),
            FileConfig::default(),
        )
        .unwrap_err();
        assert!(matches!(err, ConfigError::Missing(_)));
    }

    #[test]
    fn clipboard_only_is_server_only() {
        let s = Settings::resolve(
            &cli(&["--mode", "server", "--edge", "right", "--clipboard-only"]),
            FileConfig::default(),
        )
        .unwrap();
        assert!(matches!(
            s,
            Settings::Server {
                clipboard_only: true,
                ..
            }
        ));
        let client = Settings::resolve(
            &cli(&[
                "--mode",
                "client",
                "--connect",
                "10.0.0.5:24800",
                "--edge",
                "left",
                "--insecure",
                "--clipboard-only",
            ]),
            FileConfig::default(),
        );
        assert!(client.is_err());
    }

    #[test]
    fn cli_overrides_file() {
        let f = file(
            "mode = \"client\"\nconnect = \"10.0.0.1:4000\"\nedge = \"right\"\ninsecure = true\n",
        );
        let s = Settings::resolve(&cli(&["--connect", "10.0.0.9:5000"]), f).unwrap();
        assert_eq!(
            s,
            Settings::Client {
                connect: "10.0.0.9:5000".parse().unwrap(),
                edge: Edge::Right,
                tls: ClientTls::Enabled(Trust::Insecure),
                audio: audio::Config::default(),
            }
        );
    }

    #[test]
    fn file_values_are_used_when_cli_is_silent() {
        let f = file("mode = \"server\"\nbind = \"0.0.0.0:5555\"\nedge = \"top\"\ncert = \"c.pem\"\nkey = \"k.pem\"\n");
        let s = Settings::resolve(&cli(&[]), f).unwrap();
        assert_eq!(
            s,
            Settings::Server {
                bind: "0.0.0.0:5555".parse().unwrap(),
                edge: Edge::Top,
                tls: ServerTls::Enabled {
                    cert: Some(("c.pem".into(), "k.pem".into())),
                },
                clipboard_only: false,
                audio: audio::Config::default(),
            }
        );
    }

    #[test]
    fn demo_flag_no_longer_exists() {
        assert!(
            Cli::try_parse_from(["my-kvm", "--mode", "server", "--edge", "left", "--demo"])
                .is_err()
        );
    }

    #[test]
    fn unknown_keys_in_file_are_rejected() {
        assert!(toml::from_str::<FileConfig>("mode = \"server\"\nfoo = 1\n").is_err());
    }

    #[test]
    fn invalid_edge_in_file_is_rejected() {
        assert!(toml::from_str::<FileConfig>("edge = \"diagonal\"\n").is_err());
    }

    #[test]
    fn parse_fingerprint_accepts_colons_or_plain_hex() {
        let plain = "ab".repeat(32);
        assert_eq!(parse_fingerprint(&plain), Some([0xAB; 32]));
        assert_eq!(parse_fingerprint(FP_TEXT), Some([0xAB; 32]));
        assert_eq!(parse_fingerprint("ab"), None);
        assert_eq!(parse_fingerprint(&"zz".repeat(32)), None);
    }

    #[test]
    fn audio_is_off_by_default_and_follows_the_cli() {
        let off = Settings::resolve(
            &cli(&[
                "--mode",
                "client",
                "--connect",
                "10.0.0.2:24800",
                "--edge",
                "left",
                "--fingerprint",
                FP_TEXT,
            ]),
            FileConfig::default(),
        )
        .unwrap();
        assert!(matches!(off, Settings::Client { audio, .. } if audio == audio::Config::default()));

        let on = Settings::resolve(
            &cli(&[
                "--mode",
                "client",
                "--connect",
                "10.0.0.2:24800",
                "--edge",
                "left",
                "--fingerprint",
                FP_TEXT,
                "--audio",
                "receive",
            ]),
            FileConfig::default(),
        )
        .unwrap();
        assert!(matches!(
            on,
            Settings::Client { audio, .. }
                if audio.role == audio::Role::Receive && audio.port == audio::DEFAULT_PORT
        ));
    }

    #[test]
    fn audio_settings_come_from_the_file() {
        let f = file(
            "mode = \"server\"\nedge = \"right\"\naudio = \"send\"\naudio_port = 30000\naudio_device = \"BlackHole 2ch\"\n",
        );
        let s = Settings::resolve(&cli(&[]), f).unwrap();
        assert!(matches!(
            s,
            Settings::Server { audio, .. }
                if audio == audio::Config {
                    role: audio::Role::Send,
                    port: 30000,
                    device: Some("BlackHole 2ch".into()),
                }
        ));
    }

    #[test]
    fn audio_port_must_differ_from_the_control_port_on_the_server() {
        let err = Settings::resolve(
            &cli(&[
                "--mode",
                "server",
                "--edge",
                "right",
                "--audio",
                "send",
                "--audio-port",
                "24800",
            ]),
            FileConfig::default(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("--audio-port"), "{err}");
    }

    #[test]
    fn audio_port_zero_is_rejected() {
        let err = Settings::resolve(
            &cli(&["--mode", "server", "--edge", "right", "--audio-port", "0"]),
            FileConfig::default(),
        )
        .unwrap_err();
        assert!(err.to_string().contains("--audio-port"), "{err}");
    }
}
