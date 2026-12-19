//! Interfaz gráfica (egui/eframe), tema claro.
//!
//! La ventana solo dibuja y reenvía órdenes: el servidor o el cliente corren en un hilo propio
//! (`backend`). La configuración se guarda sola en `gui.toml` cada vez que cambia, y el icono de
//! la bandeja permite ocultar la ventana.
//!
//! - **Cliente**: a la izquierda, los servidores que anuncian su presencia en la red. Un clic
//!   rellena los datos; doble clic conecta. La primera vez, el servidor debe aprobar al equipo.
//! - **Servidor**: a la izquierda, los equipos ya emparejados. Cuando llega uno nuevo, aparece una
//!   ventana con un código que debe coincidir con el que muestra el cliente.

mod backend;
mod icon;
mod settings;
mod tray;

use std::{
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Frame, Id, Painter, Pos2, Rect, Response,
    RichText, Sense, Stroke, StrokeKind, UiBuilder, ViewportCommand,
};

use crate::{
    audio, autostart,
    config::{parse_fingerprint, Edge},
    discovery::{self, Scanner},
    i18n::{self, pick},
    link::{CoreEvent, Decision},
    notify, paths,
    status::Status,
    tls, tr,
    trust::{self, TrustStore},
};
use backend::{Backend, Plan};
use i18n::{Lang, Setting};
use settings::{GuiConfig, Role};
use tray::{Tray, TrayCommand};

/// Versión de la aplicación, tomada de `Cargo.toml`.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Cada cuánto se revisan la bandeja y el estado del núcleo aunque no haya interacción.
const POLL: Duration = Duration::from_millis(250);
/// Intervalo de animación mientras hay un vínculo activo.
const PULSE: Duration = Duration::from_millis(33);
/// Cuánto se muestra «Buscando…» tras pulsar Escanear.
const SCAN_FEEDBACK: Duration = Duration::from_secs(2);
const DEFAULT_PORT: u16 = 24800;

const WINDOW: [f32; 2] = [960.0, 720.0];
/// Tamaño mínimo: por debajo el contenido de la columna derecha no cabría.
const MIN_WINDOW: [f32; 2] = [860.0, 640.0];
const HEADER_H: f32 = 60.0;
const MARGIN: f32 = 20.0;
const GAP_COLS: f32 = 16.0;
const RADIUS: f32 = 12.0;
const FIELD_RADIUS: f32 = 8.0;

const BG: Color32 = rgb(0xF1, 0xF4, 0xF8);
const CARD: Color32 = Color32::WHITE;
const FIELD_BG: Color32 = rgb(0xF6, 0xF8, 0xFB);
const LINE: Color32 = rgb(0xE1, 0xE6, 0xEE);
const TEXT: Color32 = rgb(0x17, 0x21, 0x2B);
const MUTED: Color32 = rgb(0x6A, 0x77, 0x88);
/// Acento: selección y conexión.
const ACCENT: Color32 = rgb(0x14, 0x91, 0x7F);
const ACCENT_SOFT: Color32 = rgb(0xE7, 0xF6, 0xF3);
/// Ámbar: el control está en el otro equipo o se espera una aprobación.
const WARM: Color32 = rgb(0xC9, 0x7B, 0x00);
const WARM_SOFT: Color32 = rgb(0xFD, 0xF2, 0xDC);
const DANGER: Color32 = rgb(0xD6, 0x45, 0x45);

const MON_W: f32 = 132.0;
const MON_H: f32 = 62.0;
const GAP: f32 = 22.0;
const DIAGRAM_H: f32 = 156.0;

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// Abre la ventana y bloquea hasta que se cierra.
pub fn run() -> Result<(), String> {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("my-kvm")
        .with_inner_size(WINDOW)
        .with_min_inner_size(MIN_WINDOW);
    if let Some(icon) = icon::window() {
        viewport = viewport.with_icon(egui::IconData {
            rgba: icon.data,
            width: icon.width,
            height: icon.height,
        });
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "my-kvm",
        options,
        Box::new(|cc| {
            apply_style(&cc.egui_ctx);
            Ok(Box::new(App::new()))
        }),
    )
    .map_err(|e| e.to_string())
}

/// Texto de la posición en español.
pub fn edge_label(edge: Edge) -> &'static str {
    match edge {
        Edge::Left => pick("Izquierda", "Left"),
        Edge::Right => pick("Derecha", "Right"),
        Edge::Top => pick("Arriba", "Top"),
        Edge::Bottom => pick("Abajo", "Bottom"),
    }
}

/// Tema claro: tarjetas blancas sobre gris azulado y un solo color de acento.
fn apply_style(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::light();
    visuals.panel_fill = BG;
    visuals.window_fill = CARD;
    visuals.extreme_bg_color = FIELD_BG;
    visuals.override_text_color = Some(TEXT);
    visuals.selection.bg_fill = ACCENT_SOFT;
    visuals.selection.stroke = Stroke::new(1.0, ACCENT);
    visuals.window_stroke = Stroke::new(1.0, LINE);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    for widget in [
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
    ] {
        widget.bg_fill = FIELD_BG;
        widget.weak_bg_fill = FIELD_BG;
        widget.bg_stroke = Stroke::new(1.0, LINE);
        widget.corner_radius = CornerRadius::same(FIELD_RADIUS as u8);
    }
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT);
    ctx.set_visuals(visuals);
}

/// Dirección a la que conectarse. `0.0.0.0` sirve para escuchar, no para conectarse:
/// Windows responde «la dirección solicitada no es válida en este contexto» (os error 10049).
fn check_connect(text: &str) -> Result<SocketAddr, String> {
    let addr: SocketAddr = text.parse().map_err(|_| {
        pick(
            "dirección del servidor inválida (usa IP:puerto)",
            "invalid server address (use IP:port)",
        )
        .to_string()
    })?;
    if addr.ip().is_unspecified() {
        return Err(
            pick("la dirección del servidor no puede ser 0.0.0.0: usa la IP local que muestra el servidor", "the server address cannot be 0.0.0.0: use the local IP the server shows")
                .into(),
        );
    }
    if addr.port() == 0 {
        return Err(pick(
            "el puerto del servidor no puede ser 0",
            "the server port cannot be 0",
        )
        .into());
    }
    Ok(addr)
}

/// Solicitud de emparejamiento que espera respuesta del usuario (servidor).
struct PendingPair {
    id: u64,
    name: String,
    code: String,
}

struct App {
    config: GuiConfig,
    /// Última configuración escrita en disco.
    saved: GuiConfig,
    config_path: Option<PathBuf>,
    backend: Option<Backend>,
    tray: Option<Tray>,
    error: Option<String>,
    /// Resultado de la última acción de envío de archivos.
    notice: Option<String>,
    lan: Option<IpAddr>,
    /// Nombre de este equipo, el que ven los demás.
    host: String,
    /// Huella del certificado del servidor; `None` hasta que se calcula.
    fingerprint: Option<Result<String, String>>,
    /// Clientes aceptados por este servidor.
    trusted_clients: Arc<TrustStore>,
    /// Servidores a los que este cliente ya se ha conectado.
    trusted_servers: Arc<TrustStore>,
    scanner: Option<Scanner>,
    scan_error: Option<String>,
    scan_started: Option<Instant>,
    /// Servidor elegido de la lista: nombre y huella, para recordarlo al aceptarse.
    selected: Option<(String, [u8; 32])>,
    /// Solicitud de un equipo nuevo esperando respuesta (servidor).
    pending: Option<PendingPair>,
    /// Código que el cliente muestra mientras espera la aprobación.
    client_code: Option<String>,
    show_settings: bool,
    /// Un doble clic en la lista pide conectar en el próximo ciclo.
    start_requested: bool,
    /// Último estado visto, para avisar solo cuando cambia.
    last_status: Status,
    /// El usuario ha pedido parar: la desconexión siguiente no es una pérdida de conexión.
    stopping: bool,
    first_frame: bool,
    /// Idioma del sistema, detectado al abrir; el ajuste «Automático» lo sigue.
    system_lang: Lang,
    /// La salida se pidió desde la bandeja: ese cierre no se convierte en «ocultar».
    quitting: bool,
    /// Ya se avisó de que la aplicación sigue en la bandeja.
    tray_hint_shown: bool,
}

impl App {
    fn new() -> Self {
        let system_lang = i18n::system();
        i18n::set(system_lang);
        let config_path = settings::config_path();
        let (config, load_error) = match &config_path {
            Some(path) => settings::load(path),
            None => (
                GuiConfig::default(),
                Some(
                    pick(
                        "no se encuentra la carpeta de configuración",
                        "settings folder not found",
                    )
                    .into(),
                ),
            ),
        };
        i18n::set(config.language.resolve(system_lang));
        let tray = match Tray::new() {
            Ok(tray) => Some(tray),
            Err(e) => {
                tracing::warn!("bandeja no disponible: {e}");
                None
            }
        };
        let mut app = Self {
            saved: config.clone(),
            config,
            config_path,
            backend: None,
            tray,
            error: load_error,
            notice: None,
            lan: discovery::local_ip(),
            host: trust::host_name(),
            fingerprint: None,
            trusted_clients: TrustStore::load(paths::trusted_clients_path()),
            trusted_servers: TrustStore::load(paths::trusted_servers_path()),
            scanner: None,
            scan_error: None,
            scan_started: None,
            selected: None,
            pending: None,
            client_code: None,
            show_settings: false,
            start_requested: false,
            last_status: Status::Disconnected,
            stopping: false,
            first_frame: true,
            system_lang,
            quitting: false,
            tray_hint_shown: false,
        };
        if app.config.auto_start {
            app.start();
        }
        app
    }

    /// Guarda la configuración cuando cambia.
    fn autosave(&mut self) {
        if self.config == self.saved {
            return;
        }
        if self.config.launch_at_login != self.saved.launch_at_login {
            if let Err(e) = autostart::set(self.config.launch_at_login) {
                // No se queda marcado algo que no se ha podido aplicar.
                self.config.launch_at_login = self.saved.launch_at_login;
                self.error = Some(e);
            }
        }
        if let Some(path) = &self.config_path {
            if let Err(e) = settings::save(path, &self.config) {
                self.error = Some(tr!(
                    "no se pudo guardar la configuración: {e}",
                    "could not save settings: {e}"
                ));
            }
        }
        self.saved = self.config.clone();
    }

    /// Libera el backend cuando su hilo ha terminado y muestra el error, si lo hubo.
    fn check_backend(&mut self) {
        if self.backend.as_ref().is_some_and(Backend::is_finished) {
            if let Some(backend) = self.backend.take() {
                if let Some(e) = backend.error() {
                    self.error = Some(explain(e));
                }
            }
            self.pending = None;
            self.client_code = None;
        }
    }

    /// Atiende los avisos del núcleo. Devuelve `true` si hay que mostrar la ventana.
    fn handle_events(&mut self) -> bool {
        let Some(backend) = self.backend.as_mut() else {
            return false;
        };
        let mut show = false;
        let notifications = self.config.notifications;
        for event in backend.drain_events() {
            match event {
                CoreEvent::PairRequest { id, name, code } => {
                    if notifications {
                        notify::show(
                            "my-kvm",
                            &tr!(
                                "«{name}» quiere conectarse a este equipo.",
                                "“{name}” wants to connect to this computer."
                            ),
                        );
                    }
                    self.pending = Some(PendingPair { id, name, code });
                    show = true;
                }
                CoreEvent::PairCancelled { id } => {
                    if self.pending.as_ref().is_some_and(|p| p.id == id) {
                        self.pending = None;
                    }
                }
                CoreEvent::PairCode { code } => self.client_code = Some(code),
                CoreEvent::Accepted => {
                    self.client_code = None;
                    self.remember_server();
                }
            }
        }
        show
    }

    /// Recuerda el servidor al que se acaba de entrar, para marcarlo como verificado.
    fn remember_server(&mut self) {
        let fingerprint = self
            .selected
            .as_ref()
            .map(|(_, fp)| *fp)
            .or_else(|| parse_fingerprint(self.config.fingerprint.trim()));
        let Some(fp) = fingerprint else {
            return;
        };
        let name = self
            .selected
            .as_ref()
            .map_or_else(|| self.config.connect.clone(), |(name, _)| name.clone());
        if let Err(e) = self.trusted_servers.add(&name, &fp) {
            self.error = Some(tr!(
                "no se pudo recordar el servidor: {e}",
                "could not remember the server: {e}"
            ));
        }
    }

    /// Mantiene la escucha de anuncios solo mientras se está en modo cliente.
    fn sync_scanner(&mut self) {
        if self.config.role == Role::Client {
            if self.scanner.is_none() && self.scan_error.is_none() {
                match Scanner::start() {
                    Ok(scanner) => self.scanner = Some(scanner),
                    Err(e) => {
                        self.scan_error = Some(tr!(
                            "no se puede escuchar la red: {e}",
                            "cannot listen on the network: {e}"
                        ));
                    }
                }
            }
        } else {
            self.scanner = None;
            self.scan_error = None;
        }
    }

    /// Configuración del canal de audio según los ajustes. El puerto es el por defecto.
    fn audio_config(&self) -> audio::Config {
        audio::Config {
            role: self.config.audio,
            ..audio::Config::default()
        }
    }

    fn plan(&self) -> Result<Plan, String> {
        match self.config.role {
            Role::Server => {
                let bind: SocketAddr = self.config.bind.trim().parse().map_err(|_| {
                    pick(
                        "dirección de escucha inválida (usa IP:puerto)",
                        "invalid listen address (use IP:port)",
                    )
                    .to_string()
                })?;
                let cert = paths::server_cert_paths().ok_or(pick(
                    "no se encuentra la carpeta de configuración",
                    "settings folder not found",
                ))?;
                Ok(Plan::Server {
                    bind,
                    edge: self.config.edge,
                    cert,
                    clipboard_only: self.config.clipboard_only,
                    name: self.host.clone(),
                    trust: Arc::clone(&self.trusted_clients),
                    audio: self.audio_config(),
                })
            }
            Role::Client => {
                let connect = check_connect(self.config.connect.trim())?;
                let fingerprint = parse_fingerprint(self.config.fingerprint.trim()).ok_or(pick(
                    "la huella del servidor debe ser 32 bytes en hexadecimal (AB:CD:…)",
                    "the server fingerprint must be 32 bytes in hexadecimal (AB:CD:…)",
                ))?;
                Ok(Plan::Client {
                    connect,
                    edge: self.config.edge,
                    fingerprint,
                    identity: paths::client_cert_paths(),
                    name: self.host.clone(),
                    audio: self.audio_config(),
                })
            }
        }
    }

    /// Envía al otro equipo los archivos soltados en la ventana.
    fn send_dropped(&mut self, paths: Vec<PathBuf>, status: Status) {
        match &self.backend {
            Some(backend) if status == Status::Connected || status == Status::ControllingRemote => {
                self.notice = Some(tr!(
                    "Enviando {} elemento(s)…",
                    "Sending {} item(s)…",
                    paths.len()
                ));
                backend.send_files(paths);
            }
            _ => {
                self.error = Some(
                    pick(
                        "conecta los dos equipos antes de enviar archivos",
                        "connect both computers before sending files",
                    )
                    .into(),
                )
            }
        }
    }

    fn start(&mut self) {
        self.error = None;
        self.notice = None;
        self.stopping = false;
        match self.plan() {
            Ok(plan) => self.backend = Some(Backend::start(plan)),
            Err(e) => self.error = Some(e),
        }
    }

    fn stop(&mut self) {
        self.stopping = true;
        if let Some(backend) = &self.backend {
            backend.stop();
        }
    }

    /// Avisa con una notificación del sistema cuando se conecta o se pierde la conexión.
    fn notify_changes(&mut self, status: Status) {
        let previous = std::mem::replace(&mut self.last_status, status);
        if previous == status || !self.config.notifications {
            return;
        }
        let waiting = matches!(previous, Status::Disconnected | Status::Pairing);
        let linked = matches!(previous, Status::Connected | Status::ControllingRemote);
        if status == Status::Connected && waiting {
            let body = match self.config.role {
                Role::Server => pick("Un cliente se ha conectado.", "A client has connected."),
                Role::Client => pick("Conectado al servidor.", "Connected to the server."),
            };
            notify::show("my-kvm", body);
        } else if status == Status::Disconnected && linked && !self.stopping {
            notify::show(
                "my-kvm",
                pick(
                    "Se perdió la conexión con el otro equipo.",
                    "Connection with the other computer was lost.",
                ),
            );
        }
    }

    /// Oculta la ventana en la bandeja; sin bandeja la minimiza. La primera vez avisa de dónde está.
    fn hide_to_tray(&mut self, ctx: &egui::Context) {
        if self.tray.is_none() {
            ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
            return;
        }
        ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        if !self.tray_hint_shown {
            self.tray_hint_shown = true;
            notify::show(
                "my-kvm",
                pick(
                    "Sigue funcionando en la bandeja. Para salir, usa «Cerrar» en su icono.",
                    "Still running in the tray. To quit, use \"Close\" on its icon.",
                ),
            );
        }
    }

    /// Elige un servidor de la lista: rellena la dirección y la huella.
    fn select(&mut self, peer: &discovery::Peer) {
        self.config.connect = peer.addr.to_string();
        self.config.fingerprint = tls::format_fingerprint(&peer.fingerprint);
        self.selected = Some((peer.name.clone(), peer.fingerprint));
        self.error = None;
    }

    /// Deja los datos del servidor en blanco para escribirlos a mano.
    fn clear_selection(&mut self) {
        self.selected = None;
        self.config.connect = format!("192.168.1.10:{DEFAULT_PORT}");
        self.config.fingerprint.clear();
        self.error = None;
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        ctx.request_repaint_after(POLL);
        i18n::set(self.config.language.resolve(self.system_lang));
        // Cerrar la ventana la oculta: la aplicación solo termina con «Cerrar» en la bandeja.
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.hide_to_tray(ctx);
        }
        self.autosave();
        self.check_backend();
        self.sync_scanner();
        let status = self
            .backend
            .as_ref()
            .map_or(Status::Disconnected, Backend::status);
        notify::set_enabled(self.config.notifications);
        self.notify_changes(status);
        if self.first_frame {
            self.first_frame = false;
            if self.config.start_minimized {
                if self.tray.is_some() {
                    ctx.send_viewport_cmd(ViewportCommand::Visible(false));
                } else {
                    ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
                }
            }
        }
        if self.handle_events() {
            // Una solicitud nueva debe verse aunque la ventana esté en la bandeja.
            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
        if self.start_requested {
            self.start_requested = false;
            if self.backend.is_none() {
                self.start();
            }
        }
        if let Some(tray) = &self.tray {
            tray.set_status(
                self.backend
                    .as_ref()
                    .map_or(Status::Disconnected, Backend::status),
            );
        }

        match self.tray.as_ref().and_then(Tray::poll) {
            Some(TrayCommand::Show) => {
                ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(ViewportCommand::Focus);
            }
            Some(TrayCommand::Quit) => {
                self.quitting = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            None => {}
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let running = self.backend.is_some();
        let status = self
            .backend
            .as_ref()
            .map_or(Status::Disconnected, Backend::status);
        if self.config.role == Role::Server && self.fingerprint.is_none() {
            self.fingerprint = Some(server_fingerprint());
        }
        if status != Status::Disconnected {
            ui.ctx().request_repaint_after(PULSE);
        }

        let dropped: Vec<PathBuf> = ui.ctx().input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        let hovering = ui.ctx().input(|i| !i.raw.hovered_files.is_empty());
        if !dropped.is_empty() {
            self.send_dropped(dropped, status);
        }

        let mut gear = false;
        egui::CentralPanel::default()
            .frame(Frame::new().fill(BG))
            .show(ui, |ui| {
                let full = ui.max_rect();
                gear = header(ui, full, &mut self.config.role, !running, status);

                let body = Rect::from_min_max(
                    egui::pos2(full.left() + MARGIN, full.top() + HEADER_H + MARGIN),
                    egui::pos2(full.right() - MARGIN, full.bottom() - MARGIN),
                );
                let left_w = (body.width() * 0.38).clamp(340.0, 460.0);
                let left = Rect::from_min_size(body.min, egui::vec2(left_w, body.height()));
                let right =
                    Rect::from_min_max(egui::pos2(left.right() + GAP_COLS, body.top()), body.max);
                ui.scope_builder(UiBuilder::new().max_rect(left), |ui| {
                    self.left_panel(ui, left.height(), running);
                });
                ui.scope_builder(UiBuilder::new().max_rect(right), |ui| {
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            self.right_panel(ui, status, running, hovering);
                        });
                });
            });

        if gear {
            self.show_settings = !self.show_settings;
        }
        self.settings_window(ui.ctx());
        self.pairing_modal(ui.ctx());
    }
}

impl App {
    /// Columna izquierda: servidores de la red (cliente) o equipos emparejados (servidor).
    fn left_panel(&mut self, ui: &mut egui::Ui, height: f32, running: bool) {
        card(ui, Some(height), |ui| match self.config.role {
            Role::Client => self.network_list(ui, running),
            Role::Server => self.paired_list(ui),
        });
    }

    fn network_list(&mut self, ui: &mut egui::Ui, running: bool) {
        let searching = self
            .scan_started
            .is_some_and(|t| t.elapsed() < SCAN_FEEDBACK);
        let mut rescan = false;
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(pick("Equipos en la red", "Computers on the network"))
                    .size(16.0)
                    .strong(),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = if searching {
                    pick("Buscando…", "Searching…")
                } else {
                    pick("Escanear", "Scan")
                };
                let button = egui::Button::new(RichText::new(label).size(12.5).color(ACCENT))
                    .fill(CARD)
                    .stroke(Stroke::new(1.0, ACCENT))
                    .corner_radius(FIELD_RADIUS);
                if ui.add_enabled(!running, button).clicked() {
                    rescan = true;
                }
            });
        });
        if rescan {
            if let Some(scanner) = &self.scanner {
                scanner.clear();
            }
            self.scan_started = Some(Instant::now());
        }
        if searching {
            ui.ctx().request_repaint_after(PULSE);
        }
        ui.add_space(10.0);

        let peers = self
            .scanner
            .as_ref()
            .map(Scanner::peers)
            .unwrap_or_default();
        let current = self.config.connect.trim().to_string();
        let mut chosen: Option<(discovery::Peer, bool)> = None;

        let footer = 34.0;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .max_height((ui.available_height() - footer).max(60.0))
            .show(ui, |ui| {
                if let Some(e) = &self.scan_error {
                    ui.label(RichText::new(e).size(12.0).color(DANGER));
                } else if peers.is_empty() {
                    ui.add_space(24.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new(pick(
                                "No se ha encontrado ningún servidor.",
                                "No server found.",
                            ))
                            .size(13.0)
                            .color(MUTED),
                        );
                        ui.label(
                            RichText::new(pick(
                                "Abre my-kvm en modo Servidor en el otro equipo y pulsa Escanear.",
                                "Open my-kvm in Server mode on the other computer and press Scan.",
                            ))
                            .size(12.0)
                            .color(MUTED),
                        );
                    });
                }
                for peer in &peers {
                    let verified = self.trusted_servers.contains(&peer.fingerprint);
                    let selected = peer.addr.to_string() == current;
                    let response =
                        peer_row(ui, &peer.name, &peer.addr.to_string(), verified, selected);
                    if !running {
                        if response.double_clicked() {
                            chosen = Some((peer.clone(), true));
                        } else if response.clicked() {
                            chosen = Some((peer.clone(), false));
                        }
                    }
                    ui.add_space(8.0);
                }
            });

        if !running {
            ui.add_space(6.0);
            let add = ui.add(
                egui::Button::new(
                    RichText::new(pick("+ Añadir IP manual", "+ Add IP manually"))
                        .size(13.0)
                        .color(ACCENT),
                )
                .frame(false),
            );
            if add.clicked() {
                self.clear_selection();
            }
            if add.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
        }

        if let Some((peer, connect)) = chosen {
            self.select(&peer);
            self.start_requested = connect;
        }
    }

    fn paired_list(&mut self, ui: &mut egui::Ui) {
        ui.label(
            RichText::new(pick("Equipos emparejados", "Paired computers"))
                .size(16.0)
                .strong(),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new(pick(
                "Estos equipos entran sin pedir permiso.",
                "These computers connect without asking.",
            ))
            .size(12.0)
            .color(MUTED),
        );
        ui.add_space(10.0);

        let peers = self.trusted_clients.list();
        let mut remove: Option<String> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if peers.is_empty() {
                    ui.add_space(24.0);
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new(pick("Aún no hay equipos.", "No computers yet.")).size(13.0).color(MUTED));
                        ui.label(
                            RichText::new(
                                pick("Inicia el servidor y conecta un cliente: aquí aprobarás su solicitud.", "Start the server and connect a client: you will approve its request here."),
                            )
                            .size(12.0)
                            .color(MUTED),
                        );
                    });
                }
                for peer in &peers {
                    if paired_row(ui, &peer.name, &short_fingerprint(&peer.fingerprint)) {
                        remove = Some(peer.fingerprint.clone());
                    }
                    ui.add_space(8.0);
                }
            });
        if let Some(fingerprint) = remove {
            if let Err(e) = self.trusted_clients.remove(&fingerprint) {
                self.error = Some(tr!(
                    "no se pudo quitar el equipo: {e}",
                    "could not remove the computer: {e}"
                ));
            }
        }
    }

    /// Columna derecha: posición y datos de conexión.
    fn right_panel(&mut self, ui: &mut egui::Ui, status: Status, running: bool, hovering: bool) {
        let role = self.config.role;
        let remote = match role {
            Role::Server => pick("Cliente", "Client"),
            Role::Client => pick("Servidor", "Server"),
        };
        card(ui, None, |ui| {
            diagram(ui, &mut self.config.edge, remote, status, running);
        });
        ui.add_space(14.0);

        let mut toggle = false;
        card(ui, None, |ui| {
            if status == Status::Pairing && role == Role::Client {
                waiting_view(ui, self.client_code.as_deref());
            } else if running {
                drop_zone(ui, status, hovering, self.notice.as_deref());
            } else {
                match role {
                    Role::Server => self.server_fields(ui),
                    Role::Client => self.client_fields(ui),
                }
            }
            ui.add_space(12.0);

            let (label, fill) = match (running, role) {
                (true, _) => (pick("Detener", "Stop"), DANGER),
                (false, Role::Server) => (pick("Iniciar", "Start"), ACCENT),
                (false, Role::Client) => (pick("Conectar", "Connect"), ACCENT),
            };
            if primary_button(ui, label, fill) {
                toggle = true;
            }

            if let Some(error) = &self.error {
                ui.add_space(8.0);
                ui.label(RichText::new(error).size(12.0).color(DANGER));
            }

            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(pick("Iniciar automáticamente", "Start automatically"))
                        .size(13.0),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    toggle_switch(ui, &mut self.config.auto_start);
                });
            });
        });

        if toggle {
            if running {
                self.stop();
            } else {
                self.start();
            }
        }
    }

    fn client_fields(&mut self, ui: &mut egui::Ui) {
        field(ui, pick("SERVIDOR", "SERVER"), &mut self.config.connect);
        copy_field(
            ui,
            pick("HUELLA SHA-256", "SHA-256 FINGERPRINT"),
            &mut self.config.fingerprint,
        );
    }

    fn server_fields(&mut self, ui: &mut egui::Ui) {
        field(
            ui,
            pick("DIRECCIÓN DE ESCUCHA", "LISTEN ADDRESS"),
            &mut self.config.bind,
        );
        if let Some(ip) = self.lan {
            let port = self
                .config
                .bind
                .trim()
                .parse::<SocketAddr>()
                .map_or(DEFAULT_PORT, |addr| addr.port());
            let mut text = format!("{ip}:{port}");
            copy_field(
                ui,
                pick(
                    "IP LOCAL (para conectar a mano)",
                    "LOCAL IP (to connect manually)",
                ),
                &mut text,
            );
        }
        match &self.fingerprint {
            Some(Ok(text)) => {
                let mut text = text.clone();
                copy_field(ui, pick("HUELLA SHA-256", "SHA-256 FINGERPRINT"), &mut text);
            }
            Some(Err(e)) => {
                ui.label(RichText::new(e).size(12.0).color(DANGER));
            }
            None => {}
        }
    }

    /// Ventana de ajustes que abre el engranaje.
    fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.show_settings {
            return;
        }
        let mut open = true;
        let mut hide = false;
        egui::Window::new(pick("Ajustes", "Settings"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::RIGHT_TOP, egui::vec2(-MARGIN, HEADER_H + 8.0))
            .show(ctx, |ui| {
                ui.set_width(300.0);
                ui.add_enabled_ui(self.backend.is_none(), |ui| {
                    ui.checkbox(
                        &mut self.config.clipboard_only,
                        pick(
                            "Solo portapapeles (el cursor no cruza)",
                            "Clipboard only (the cursor does not cross)",
                        ),
                    )
                    .on_hover_text(pick(
                        "Aplica al servidor, la próxima vez que se inicie",
                        "Applies to the server the next time it starts",
                    ));
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(pick("Compartir audio", "Share audio"));
                        egui::ComboBox::from_id_salt("audio_role")
                            .selected_text(audio_label(self.config.audio))
                            .show_ui(ui, |ui| {
                                for role in [audio::Role::Off, audio::Role::Send, audio::Role::Receive] {
                                    ui.selectable_value(
                                        &mut self.config.audio,
                                        role,
                                        audio_label(role),
                                    );
                                }
                            })
                            .response
                            .on_hover_text(pick(
                                "Un equipo envía y el otro recibe. Aplica al iniciar el servidor o el cliente",
                                "One machine sends and the other receives. Applies when the server or client starts",
                            ));
                    });
                });
                ui.add_space(4.0);
                ui.checkbox(
                    &mut self.config.notifications,
                    pick(
                        "Avisos al conectar y desconectar",
                        "Notifications on connect and disconnect",
                    ),
                );
                ui.checkbox(
                    &mut self.config.launch_at_login,
                    pick("Iniciar con el sistema", "Start with the system"),
                );
                ui.checkbox(
                    &mut self.config.start_minimized,
                    pick(
                        "Iniciar minimizado en la bandeja",
                        "Start minimized to the tray",
                    ),
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(pick("Idioma", "Language"));
                    let shown = match self.config.language {
                        Setting::Auto => pick("Automático (sistema)", "Automatic (system)"),
                        Setting::Es => "Español",
                        Setting::En => "English",
                    };
                    egui::ComboBox::from_id_salt("language")
                        .selected_text(shown)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.config.language,
                                Setting::Auto,
                                pick("Automático (sistema)", "Automatic (system)"),
                            );
                            ui.selectable_value(&mut self.config.language, Setting::Es, "Español");
                            ui.selectable_value(&mut self.config.language, Setting::En, "English");
                        });
                });
                ui.add_space(8.0);
                if ui
                    .button(pick("Minimizar a bandeja", "Minimize to tray"))
                    .clicked()
                {
                    hide = true;
                }
                ui.add_space(8.0);
                ui.label(
                    RichText::new(pick(
                        "Emergencia: Ctrl + Alt + Shift + Esc",
                        "Emergency: Ctrl + Alt + Shift + Esc",
                    ))
                    .size(11.5)
                    .color(MUTED),
                );
                ui.label(
                    RichText::new(pick(
                        "Bloqueo de ambos equipos: Ctrl + Alt + Shift + L",
                        "Lock both computers: Ctrl + Alt + Shift + L",
                    ))
                    .size(11.5)
                    .color(MUTED),
                );
                ui.add_space(8.0);
                ui.label(
                    RichText::new(format!("my-kvm v{VERSION} · GPL-3.0-or-later"))
                        .size(11.5)
                        .color(MUTED),
                );
            });
        self.show_settings = open;
        if hide {
            self.show_settings = false;
            if self.tray.is_none() {
                self.error = Some(
                    pick(
                        "bandeja no disponible en esta plataforma: se minimiza la ventana",
                        "tray not available on this platform: the window is minimized instead",
                    )
                    .into(),
                );
            }
            self.hide_to_tray(ctx);
        }
    }

    /// Ventana modal con la solicitud de un equipo nuevo (servidor).
    fn pairing_modal(&mut self, ctx: &egui::Context) {
        let Some(pending) = &self.pending else {
            return;
        };
        let mut decision = None;
        egui::Modal::new(Id::unique("pairing")).show(ctx, |ui| {
            ui.set_width(340.0);
            ui.label(
                RichText::new(pick("Solicitud de conexión", "Connection request"))
                    .size(18.0)
                    .strong(),
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new(tr!(
                    "«{}» quiere conectarse a este equipo.",
                    "“{}” wants to connect to this computer.",
                    pending.name
                ))
                .size(13.0),
            );
            ui.add_space(12.0);
            ui.label(
                RichText::new(pick(
                    "Comprueba que este código es el mismo que ve en su pantalla:",
                    "Check that this code matches the one on its screen:",
                ))
                .size(12.0)
                .color(MUTED),
            );
            ui.add_space(8.0);
            code_box(ui, &pending.code);
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                let width = (ui.available_width() - 8.0) / 2.0;
                let reject = egui::Button::new(
                    RichText::new(pick("Rechazar", "Reject"))
                        .size(14.0)
                        .color(DANGER),
                )
                .fill(CARD)
                .stroke(Stroke::new(1.0, DANGER))
                .corner_radius(FIELD_RADIUS);
                if ui.add_sized(egui::vec2(width, 38.0), reject).clicked() {
                    decision = Some(Decision::Reject(pending.id));
                }
                let accept = egui::Button::new(
                    RichText::new(pick("Aceptar", "Accept"))
                        .size(14.0)
                        .strong()
                        .color(Color32::WHITE),
                )
                .fill(ACCENT)
                .stroke(Stroke::NONE)
                .corner_radius(FIELD_RADIUS);
                if ui.add_sized(egui::vec2(width, 38.0), accept).clicked() {
                    decision = Some(Decision::Accept(pending.id));
                }
            });
        });
        if let Some(decision) = decision {
            if let Some(backend) = &self.backend {
                backend.decide(decision);
            }
            self.pending = None;
        }
    }
}

/// Texto corto de una huella para listas (`AB:CD:EF:12…`).
fn short_fingerprint(fingerprint: &str) -> String {
    let short: String = fingerprint.chars().take(11).collect();
    if fingerprint.chars().count() > 11 {
        format!("{short}…")
    } else {
        short
    }
}

/// Calcula la huella desde el certificado guardado. Lo crea si todavía no existe, como al arrancar.
fn server_fingerprint() -> Result<String, String> {
    let cert = paths::server_cert_paths().ok_or(pick(
        "no se encuentra la carpeta de configuración",
        "settings folder not found",
    ))?;
    let (_, fingerprint) = tls::server_acceptor(Some(&cert)).map_err(|e| e.to_string())?;
    Ok(tls::format_fingerprint(&fingerprint))
}

/// Traduce errores del sistema poco claros a instrucciones concretas.
fn explain(error: String) -> String {
    if error.contains("10049") {
        return pick(
            "esa dirección no pertenece a este equipo. En el servidor usa 0.0.0.0:24800 \
             para escuchar en todas las redes; en el cliente, la IP del servidor.",
            "that address does not belong to this computer. On the server use 0.0.0.0:24800 \
             to listen on all networks; on the client, the server's IP.",
        )
        .into();
    }
    error
}

// ───────────────────────────── cabecera ─────────────────────────────

/// Cabecera: logo, selector de rol centrado, estado y engranaje. Devuelve `true` si se pulsó el engranaje.
fn header(ui: &mut egui::Ui, full: Rect, role: &mut Role, enabled: bool, status: Status) -> bool {
    let rect = Rect::from_min_size(full.min, egui::vec2(full.width(), HEADER_H));
    let painter = ui.painter().clone();
    painter.rect_filled(rect, 0.0, CARD);
    painter.line_segment(
        [rect.left_bottom(), rect.right_bottom()],
        Stroke::new(1.0, LINE),
    );

    // Logo: dos pantallas unidas por el acento.
    let logo = Rect::from_min_size(
        egui::pos2(rect.left() + MARGIN, rect.center().y - 15.0),
        egui::vec2(30.0, 30.0),
    );
    painter.rect_filled(logo, 9.0, ACCENT);
    let screen = Rect::from_center_size(logo.center(), egui::vec2(16.0, 11.0));
    painter.rect_stroke(
        screen,
        2.5,
        Stroke::new(1.8, Color32::WHITE),
        StrokeKind::Inside,
    );
    painter.line_segment(
        [
            egui::pos2(logo.center().x, screen.bottom()),
            egui::pos2(logo.center().x, screen.bottom() + 3.5),
        ],
        Stroke::new(1.8, Color32::WHITE),
    );
    painter.text(
        egui::pos2(logo.right() + 10.0, rect.center().y),
        Align2::LEFT_CENTER,
        "my-kvm",
        FontId::proportional(18.0),
        TEXT,
    );

    // Selector Servidor | Cliente.
    let seg = Rect::from_center_size(rect.center(), egui::vec2(236.0, 36.0));
    painter.rect_filled(seg, 18.0, FIELD_BG);
    painter.rect_stroke(seg, 18.0, Stroke::new(1.0, LINE), StrokeKind::Inside);
    for (i, (option, label)) in [
        (Role::Server, pick("Servidor", "Server")),
        (Role::Client, pick("Cliente", "Client")),
    ]
    .into_iter()
    .enumerate()
    {
        let half = Rect::from_min_size(
            egui::pos2(seg.left() + 3.0 + i as f32 * 115.0, seg.top() + 3.0),
            egui::vec2(115.0, 30.0),
        );
        let selected = *role == option;
        if selected {
            painter.rect_filled(half, 15.0, CARD);
            painter.rect_stroke(half, 15.0, Stroke::new(1.0, LINE), StrokeKind::Inside);
        }
        painter.text(
            half.center(),
            Align2::CENTER_CENTER,
            label,
            FontId::proportional(13.5),
            if selected { TEXT } else { MUTED },
        );
        if enabled {
            let response = ui.interact(half, ui.scope_id().with(("role", i)), Sense::click());
            if response.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if response.clicked() {
                *role = option;
            }
        }
    }

    // Engranaje.
    let gear_rect = Rect::from_center_size(
        egui::pos2(rect.right() - MARGIN - 16.0, rect.center().y),
        egui::vec2(34.0, 34.0),
    );
    let response = ui.interact(gear_rect, ui.scope_id().with("gear"), Sense::click());
    if response.hovered() {
        painter.rect_filled(gear_rect, 10.0, FIELD_BG);
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    paint_gear(&painter, gear_rect.center(), MUTED);

    // Estado.
    status_pill(
        ui,
        &painter,
        gear_rect.left() - 12.0,
        rect.center().y,
        status,
    );

    response.clicked()
}

fn paint_gear(painter: &Painter, center: Pos2, color: Color32) {
    let stroke = Stroke::new(1.6, color);
    painter.circle_stroke(center, 6.0, stroke);
    painter.circle_stroke(center, 2.4, stroke);
    for i in 0..8 {
        let angle = i as f32 * std::f32::consts::FRAC_PI_4;
        let dir = egui::vec2(angle.cos(), angle.sin());
        painter.line_segment(
            [center + dir * 6.5, center + dir * 9.0],
            Stroke::new(2.2, color),
        );
    }
}

/// Píldora con el estado, alineada a la derecha en `right_x`.
fn status_pill(ui: &egui::Ui, painter: &Painter, right_x: f32, y: f32, status: Status) {
    let (fg, bg) = match status {
        Status::Disconnected => (MUTED, FIELD_BG),
        Status::Connected => (ACCENT, ACCENT_SOFT),
        Status::ControllingRemote | Status::Pairing => (WARM, WARM_SOFT),
    };
    let galley = painter.layout_no_wrap(status.label().into(), FontId::proportional(12.5), fg);
    let width = 12.0 + 8.0 + 8.0 + galley.size().x + 14.0;
    let rect = Rect::from_min_size(
        egui::pos2(right_x - width, y - 14.0),
        egui::vec2(width, 28.0),
    );
    painter.rect_filled(rect, 14.0, bg);
    let dot = egui::pos2(rect.left() + 16.0, y);
    if status != Status::Disconnected {
        let t = ui.input(|i| i.time) as f32;
        let pulse = (t * 2.5).sin() * 0.5 + 0.5;
        painter.circle_filled(dot, 3.5 + 2.5 * pulse, fg.gamma_multiply(0.25));
    }
    painter.circle_filled(dot, 3.5, fg);
    painter.galley(
        egui::pos2(rect.left() + 28.0, y - galley.size().y / 2.0),
        galley,
        fg,
    );
}

// ───────────────────────────── componentes ─────────────────────────────

/// Tarjeta blanca de ancho completo. Con `min_height` ocupa ese alto aunque tenga poco contenido.
fn card(ui: &mut egui::Ui, min_height: Option<f32>, add: impl FnOnce(&mut egui::Ui)) {
    const PAD: f32 = 16.0;
    Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(RADIUS)
        .inner_margin(PAD)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            if let Some(h) = min_height {
                ui.set_min_height(h - 2.0 * PAD - 2.0);
            }
            add(ui);
        });
}

/// Fila de un servidor encontrado en la red.
fn peer_row(ui: &mut egui::Ui, name: &str, addr: &str, verified: bool, selected: bool) -> Response {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 62.0), Sense::click());
    let hovered = response.hovered();
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let painter = ui.painter();
    let fill = if selected {
        ACCENT_SOFT
    } else if hovered {
        FIELD_BG
    } else {
        CARD
    };
    painter.rect_filled(rect, 10.0, fill);
    painter.rect_stroke(
        rect,
        10.0,
        if selected {
            Stroke::new(1.5, ACCENT)
        } else {
            Stroke::new(1.0, LINE)
        },
        StrokeKind::Inside,
    );

    let icon = Rect::from_center_size(
        egui::pos2(rect.left() + 14.0 + 18.0, rect.center().y),
        egui::vec2(36.0, 36.0),
    );
    painter.rect_filled(icon, 9.0, if selected { CARD } else { FIELD_BG });
    paint_monitor(
        painter,
        icon.center(),
        if selected { ACCENT } else { MUTED },
    );

    painter.text(
        egui::pos2(icon.right() + 12.0, rect.center().y - 9.0),
        Align2::LEFT_CENTER,
        name,
        FontId::proportional(14.5),
        TEXT,
    );
    painter.text(
        egui::pos2(icon.right() + 12.0, rect.center().y + 10.0),
        Align2::LEFT_CENTER,
        addr,
        FontId::monospace(11.5),
        MUTED,
    );

    let (label, fg, bg) = if verified {
        (
            pick("Verificado", "Verified"),
            ACCENT,
            if selected { CARD } else { ACCENT_SOFT },
        )
    } else {
        (pick("Disponible", "Available"), MUTED, FIELD_BG)
    };
    let galley = painter.layout_no_wrap(label.into(), FontId::proportional(11.5), fg);
    let badge = Rect::from_min_size(
        egui::pos2(
            rect.right() - 12.0 - galley.size().x - 20.0,
            rect.center().y - 11.0,
        ),
        egui::vec2(galley.size().x + 20.0, 22.0),
    );
    painter.rect_filled(badge, 11.0, bg);
    painter.galley(
        egui::pos2(
            badge.left() + 10.0,
            badge.center().y - galley.size().y / 2.0,
        ),
        galley,
        fg,
    );
    response
}

/// Fila de un equipo emparejado, con botón para quitarlo. Devuelve `true` si se pulsó «Quitar».
fn paired_row(ui: &mut egui::Ui, name: &str, fingerprint: &str) -> bool {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 62.0), Sense::hover());
    let painter = ui.painter().clone();
    painter.rect_filled(rect, 10.0, CARD);
    painter.rect_stroke(rect, 10.0, Stroke::new(1.0, LINE), StrokeKind::Inside);
    let icon = Rect::from_center_size(
        egui::pos2(rect.left() + 14.0 + 18.0, rect.center().y),
        egui::vec2(36.0, 36.0),
    );
    painter.rect_filled(icon, 9.0, ACCENT_SOFT);
    paint_monitor(&painter, icon.center(), ACCENT);
    painter.text(
        egui::pos2(icon.right() + 12.0, rect.center().y - 9.0),
        Align2::LEFT_CENTER,
        name,
        FontId::proportional(14.5),
        TEXT,
    );
    painter.text(
        egui::pos2(icon.right() + 12.0, rect.center().y + 10.0),
        Align2::LEFT_CENTER,
        fingerprint,
        FontId::monospace(11.5),
        MUTED,
    );
    let button = Rect::from_center_size(
        egui::pos2(rect.right() - 12.0 - 28.0, rect.center().y),
        egui::vec2(56.0, 26.0),
    );
    let response = ui.interact(
        button,
        ui.scope_id().with(("remove", fingerprint, name)),
        Sense::click(),
    );
    if response.hovered() {
        painter.rect_filled(button, 8.0, WARM_SOFT);
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    painter.text(
        button.center(),
        Align2::CENTER_CENTER,
        pick("Quitar", "Remove"),
        FontId::proportional(12.0),
        DANGER,
    );
    response.clicked()
}

fn paint_monitor(painter: &Painter, center: Pos2, color: Color32) {
    let screen = Rect::from_center_size(center - egui::vec2(0.0, 2.0), egui::vec2(18.0, 12.0));
    painter.rect_stroke(screen, 2.5, Stroke::new(1.7, color), StrokeKind::Inside);
    painter.line_segment(
        [
            egui::pos2(center.x - 4.0, screen.bottom() + 4.0),
            egui::pos2(center.x + 4.0, screen.bottom() + 4.0),
        ],
        Stroke::new(1.7, color),
    );
}

/// Etiqueta pequeña en mayúsculas y campo de texto en monoespaciado.
fn field(ui: &mut egui::Ui, label: &str, value: &mut String) {
    ui.label(RichText::new(label).size(11.0).color(MUTED));
    ui.add_space(2.0);
    ui.add(
        egui::TextEdit::singleline(value)
            .font(egui::TextStyle::Monospace)
            .margin(egui::vec2(10.0, 8.0))
            .desired_width(f32::INFINITY),
    );
    ui.add_space(10.0);
}

/// Campo con un icono para copiar su contenido.
fn copy_field(ui: &mut egui::Ui, label: &str, value: &mut String) {
    ui.label(RichText::new(label).size(11.0).color(MUTED));
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.add(
            egui::TextEdit::singleline(value)
                .font(egui::TextStyle::Monospace)
                .margin(egui::vec2(10.0, 8.0))
                .desired_width(ui.available_width() - 40.0),
        );
        if copy_icon(ui) {
            ui.ctx().copy_text(value.clone());
        }
    });
    ui.add_space(10.0);
}

/// Icono de copiar (dos hojas). `true` si se ha pulsado.
fn copy_icon(ui: &mut egui::Ui) -> bool {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(34.0, 34.0), Sense::click());
    let painter = ui.painter();
    let hovered = response.hovered();
    painter.rect_filled(
        rect,
        FIELD_RADIUS,
        if hovered { ACCENT_SOFT } else { FIELD_BG },
    );
    painter.rect_stroke(
        rect,
        FIELD_RADIUS,
        Stroke::new(1.0, LINE),
        StrokeKind::Inside,
    );
    let color = if hovered { ACCENT } else { MUTED };
    let stroke = Stroke::new(1.5, color);
    let c = rect.center();
    painter.rect_stroke(
        Rect::from_center_size(c + egui::vec2(2.0, 2.0), egui::vec2(10.0, 11.0)),
        2.0,
        stroke,
        StrokeKind::Inside,
    );
    painter.rect_stroke(
        Rect::from_center_size(c - egui::vec2(2.0, 2.0), egui::vec2(10.0, 11.0)),
        2.0,
        stroke,
        StrokeKind::Inside,
    );
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response.on_hover_text(pick("Copiar", "Copy")).clicked()
}

/// Botón principal de ancho completo.
fn primary_button(ui: &mut egui::Ui, label: &str, fill: Color32) -> bool {
    let button = egui::Button::new(
        RichText::new(label)
            .size(15.0)
            .strong()
            .color(Color32::WHITE),
    )
    .fill(fill)
    .stroke(Stroke::NONE)
    .corner_radius(FIELD_RADIUS)
    .min_size(egui::vec2(ui.available_width(), 42.0));
    ui.add(button).clicked()
}

/// Interruptor deslizante.
fn toggle_switch(ui: &mut egui::Ui, on: &mut bool) {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(40.0, 22.0), Sense::click());
    if response.clicked() {
        *on = !*on;
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let painter = ui.painter();
    painter.rect_filled(rect, 11.0, if *on { ACCENT } else { LINE });
    let x = if *on {
        rect.right() - 11.0
    } else {
        rect.left() + 11.0
    };
    painter.circle_filled(egui::pos2(x, rect.center().y), 8.0, Color32::WHITE);
}

/// Código de seis cifras en grande.
fn code_box(ui: &mut egui::Ui, code: &str) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 64.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 10.0, ACCENT_SOFT);
    painter.rect_stroke(rect, 10.0, Stroke::new(1.0, ACCENT), StrokeKind::Inside);
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        code,
        FontId::monospace(30.0),
        ACCENT,
    );
}

/// Vista del cliente mientras el servidor decide si lo acepta.
fn waiting_view(ui: &mut egui::Ui, code: Option<&str>) {
    ui.label(
        RichText::new(pick("Esperando aprobación", "Waiting for approval"))
            .size(15.0)
            .strong()
            .color(WARM),
    );
    ui.add_space(4.0);
    ui.label(
        RichText::new(pick(
            "En el servidor debe aparecer una solicitud con este mismo código:",
            "A request with this same code should appear on the server:",
        ))
        .size(12.0)
        .color(MUTED),
    );
    ui.add_space(10.0);
    match code {
        Some(code) => code_box(ui, code),
        None => {
            ui.label(RichText::new("…").size(20.0).color(MUTED));
        }
    }
}

/// Zona para soltar archivos que se envían al otro equipo.
fn drop_zone(ui: &mut egui::Ui, status: Status, hovering: bool, notice: Option<&str>) {
    let ready = matches!(status, Status::Connected | Status::ControllingRemote);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 96.0), Sense::hover());
    let active = ready && hovering;
    let painter = ui.painter();
    painter.rect_filled(rect, 10.0, if active { ACCENT_SOFT } else { FIELD_BG });
    painter.rect_stroke(
        rect,
        10.0,
        Stroke::new(
            if active { 1.5 } else { 1.0 },
            if active { ACCENT } else { LINE },
        ),
        StrokeKind::Inside,
    );
    let title = if !ready {
        pick("Esperando conexión…", "Waiting for connection…")
    } else if active {
        pick("Suelta para enviar", "Drop to send")
    } else {
        pick(
            "Arrastra archivos aquí para enviarlos",
            "Drag files here to send them",
        )
    };
    let title_pos = if notice.is_some() {
        rect.center() - egui::vec2(0.0, 9.0)
    } else {
        rect.center()
    };
    painter.text(
        title_pos,
        Align2::CENTER_CENTER,
        title,
        FontId::proportional(13.5),
        if ready { TEXT } else { MUTED },
    );
    if let Some(text) = notice {
        painter.text(
            rect.center() + egui::vec2(0.0, 11.0),
            Align2::CENTER_CENTER,
            text,
            FontId::proportional(11.5),
            MUTED,
        );
    }
}

// ───────────────────────────── diagrama ─────────────────────────────

/// Diagrama de los dos equipos con las cuatro posiciones. Tocar un lado también elige posición.
fn diagram(ui: &mut egui::Ui, edge: &mut Edge, remote: &str, status: Status, running: bool) {
    ui.label(
        RichText::new(tr!("POSICIÓN DEL {}", "{} POSITION", remote.to_uppercase()))
            .size(11.5)
            .color(MUTED),
    );
    ui.add_space(8.0);

    let (response, painter) =
        ui.allocate_painter(egui::vec2(ui.available_width(), DIAGRAM_H), Sense::click());
    let area = response.rect;

    // Mientras se pasa el ratón, se muestra la posición que se elegiría al tocar.
    let preview = if running {
        None
    } else {
        response.hover_pos().map(|p| pick_edge(p, area))
    };
    if preview.is_some() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let shown = preview.unwrap_or(*edge);

    let link = match status {
        Status::Disconnected => None,
        Status::Connected => Some(ACCENT),
        Status::ControllingRemote | Status::Pairing => Some(WARM),
    };
    paint_diagram(&painter, area, shown, remote, link, preview.is_some());

    if let Some(choice) = preview {
        if response.clicked() {
            *edge = choice;
        }
    }

    ui.add_space(12.0);
    let chip_w = 92.0;
    let total = 4.0 * chip_w + 3.0 * 8.0;
    ui.horizontal(|ui| {
        ui.add_space(((ui.available_width() - total) / 2.0).max(0.0));
        ui.spacing_mut().item_spacing.x = 8.0;
        for option in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            let selected = *edge == option;
            let chip = egui::Button::new(
                RichText::new(edge_label(option))
                    .size(12.5)
                    .color(if selected { Color32::WHITE } else { TEXT }),
            )
            .fill(if selected { ACCENT } else { CARD })
            .stroke(if selected {
                Stroke::NONE
            } else {
                Stroke::new(1.0, LINE)
            })
            .corner_radius(14.0)
            .min_size(egui::vec2(chip_w, 28.0));
            if ui
                .add_enabled(!running, chip)
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                *edge = option;
            }
        }
    });
}

/// Lado del diagrama más cercano al puntero, medido desde el centro.
fn pick_edge(pos: egui::Pos2, area: Rect) -> Edge {
    let c = area.center();
    let dx = (pos.x - c.x) / (area.width() / 2.0);
    let dy = (pos.y - c.y) / (area.height() / 2.0);
    if dx.abs() > dy.abs() {
        if dx < 0.0 {
            Edge::Left
        } else {
            Edge::Right
        }
    } else if dy < 0.0 {
        Edge::Top
    } else {
        Edge::Bottom
    }
}

/// Rectángulos de (este equipo, otro equipo), centrados en el área, según el lado elegido.
fn layout(area: Rect, edge: Edge) -> (Rect, Rect) {
    let horizontal = matches!(edge, Edge::Left | Edge::Right);
    let (size, step) = if horizontal {
        (
            egui::vec2(2.0 * MON_W + GAP, MON_H),
            egui::vec2(MON_W + GAP, 0.0),
        )
    } else {
        (
            egui::vec2(MON_W, 2.0 * MON_H + GAP),
            egui::vec2(0.0, MON_H + GAP),
        )
    };
    let group = Rect::from_center_size(area.center(), size);
    let first = Rect::from_min_size(group.min, egui::vec2(MON_W, MON_H));
    let second = first.translate(step);
    match edge {
        Edge::Left | Edge::Top => (second, first),
        Edge::Right | Edge::Bottom => (first, second),
    }
}

/// Lado de este equipo que mira hacia el otro.
fn facing_side(central: Rect, edge: Edge) -> [egui::Pos2; 2] {
    match edge {
        Edge::Left => [central.left_top(), central.left_bottom()],
        Edge::Right => [central.right_top(), central.right_bottom()],
        Edge::Top => [central.left_top(), central.right_top()],
        Edge::Bottom => [central.left_bottom(), central.right_bottom()],
    }
}

fn paint_diagram(
    painter: &Painter,
    area: Rect,
    edge: Edge,
    remote: &str,
    link: Option<Color32>,
    preview: bool,
) {
    // Fondo punteado.
    painter.rect_filled(area, 10.0, FIELD_BG);
    let inner = area.shrink(8.0);
    let step = 14.0;
    let mut y = inner.top();
    while y <= inner.bottom() {
        let mut x = inner.left();
        while x <= inner.right() {
            painter.circle_filled(egui::pos2(x, y), 0.9, LINE);
            x += step;
        }
        y += step;
    }

    let (central, other) = layout(area, edge);
    let accent = link.unwrap_or(ACCENT);

    // Este equipo.
    painter.rect_filled(central, 10.0, CARD);
    painter.rect_stroke(central, 10.0, Stroke::new(1.0, LINE), StrokeKind::Inside);
    painter.text(
        central.center(),
        Align2::CENTER_CENTER,
        pick("Este equipo", "This computer"),
        FontId::proportional(13.0),
        MUTED,
    );

    // Otro equipo: con el acento; más tenue si solo es una vista previa.
    painter.rect_filled(other, 10.0, if preview { CARD } else { ACCENT_SOFT });
    painter.rect_stroke(other, 10.0, Stroke::new(1.5, accent), StrokeKind::Inside);
    painter.text(
        other.center(),
        Align2::CENTER_CENTER,
        remote,
        FontId::proportional(13.5),
        accent,
    );

    // Barra entre los dos, en el lado que mira al otro equipo.
    let [p, q] = facing_side(central, edge);
    let nudge = match edge {
        Edge::Left => egui::vec2(-GAP / 2.0, 0.0),
        Edge::Right => egui::vec2(GAP / 2.0, 0.0),
        Edge::Top => egui::vec2(0.0, -GAP / 2.0),
        Edge::Bottom => egui::vec2(0.0, GAP / 2.0),
    };
    painter.line_segment([p + nudge, q + nudge], Stroke::new(4.0, accent));
}

/// Nombre visible de un papel de audio.
fn audio_label(role: audio::Role) -> &'static str {
    match role {
        audio::Role::Off => pick("Desactivado", "Off"),
        audio::Role::Send => pick(
            "Enviar audio desde este equipo",
            "Send audio from this machine",
        ),
        audio::Role::Receive => pick(
            "Recibir audio en este equipo",
            "Receive audio on this machine",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edge_labels_are_spanish() {
        assert_eq!(edge_label(Edge::Left), pick("Izquierda", "Left"));
        assert_eq!(edge_label(Edge::Right), pick("Derecha", "Right"));
        assert_eq!(edge_label(Edge::Top), pick("Arriba", "Top"));
        assert_eq!(edge_label(Edge::Bottom), pick("Abajo", "Bottom"));
    }

    #[test]
    fn picks_the_side_nearest_to_the_pointer() {
        let area = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(400.0, 200.0));
        assert_eq!(pick_edge(egui::pos2(390.0, 100.0), area), Edge::Right);
        assert_eq!(pick_edge(egui::pos2(10.0, 100.0), area), Edge::Left);
        assert_eq!(pick_edge(egui::pos2(200.0, 2.0), area), Edge::Top);
        assert_eq!(pick_edge(egui::pos2(200.0, 198.0), area), Edge::Bottom);
    }

    #[test]
    fn remote_monitor_sits_on_the_chosen_side() {
        let area = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(400.0, 200.0));
        let (central, other) = layout(area, Edge::Right);
        assert!(other.min.x > central.max.x);
        let (central, other) = layout(area, Edge::Left);
        assert!(other.max.x < central.min.x);
        let (central, other) = layout(area, Edge::Top);
        assert!(other.max.y < central.min.y);
        let (central, other) = layout(area, Edge::Bottom);
        assert!(other.min.y > central.max.y);
    }

    #[test]
    fn bind_conflict_gets_a_clear_hint() {
        let text = explain("la dirección solicitada no es válida (os error 10049)".into());
        assert!(text.contains("0.0.0.0:24800"));
        assert_eq!(explain("otro error".into()), "otro error");
    }

    #[test]
    fn connect_rejects_unspecified_and_port_zero() {
        assert!(check_connect("0.0.0.0:24800").is_err());
        assert!(check_connect("[::]:24800").is_err());
        assert!(check_connect("192.168.1.45:0").is_err());
        assert!(check_connect("no-es-una-ip").is_err());
        assert_eq!(
            check_connect("192.168.1.45:24800").unwrap(),
            "192.168.1.45:24800".parse().unwrap()
        );
    }

    #[test]
    fn vertical_layout_fits_the_diagram_area() {
        let area = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(480.0, DIAGRAM_H));
        let (central, other) = layout(area, Edge::Top);
        assert!(other.min.y >= area.min.y && central.max.y <= area.max.y);
    }

    #[test]
    fn long_fingerprints_are_shortened() {
        let full = tls::format_fingerprint(&[0xAB; 32]);
        assert_eq!(short_fingerprint(&full), "AB:AB:AB:AB…");
        assert_eq!(short_fingerprint("AB:CD"), "AB:CD");
    }
}
