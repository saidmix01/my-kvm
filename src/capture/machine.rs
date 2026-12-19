//! Máquinas de estado puras (sin efectos de sistema) para servidor y cliente.
//!
//! Devuelven acciones que el bucle de cada modo ejecuta. Así la lógica de
//! conmutación se puede probar en cualquier plataforma.

use super::{
    emergency::EmergencyDetector,
    geometry::{at_edge, inset_from, Point, Rect},
    RawEvent,
};
use crate::{config::Edge, protocol::Message};

/// Efecto que debe ejecutar el servidor.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Oculta el cursor local, lo ancla y suprime la entrada local.
    Grab(Point),
    /// Muestra el cursor local, lo coloca en el punto indicado y devuelve la entrada.
    Release(Point),
    /// Envía un mensaje al cliente.
    Send(Message),
    /// Bloquea la sesión de este equipo.
    LockLocal,
}

/// Estado del servidor: `Local` (la entrada controla este equipo) o `Remote`
/// (la entrada controla el cliente).
#[derive(Debug)]
pub struct ServerMachine {
    edge: Edge,
    bounds: Rect,
    remote: bool,
    last: Point,
    emergency: EmergencyDetector,
    lock: EmergencyDetector,
}

impl ServerMachine {
    pub fn new(edge: Edge, bounds: Rect) -> Self {
        Self {
            edge,
            bounds,
            remote: false,
            last: bounds.center(),
            emergency: EmergencyDetector::default(),
            lock: EmergencyDetector::lock(),
        }
    }

    pub fn is_remote(&self) -> bool {
        self.remote
    }

    /// Procesa un evento de captura. `client_connected` indica si hay un cliente al que ceder el control.
    pub fn on_raw(&mut self, event: RawEvent, client_connected: bool) -> Vec<Action> {
        match event {
            RawEvent::Position(p) => {
                self.last = p;
                if !self.remote && client_connected && at_edge(p, self.edge, self.bounds) {
                    self.remote = true;
                    return vec![
                        Action::Grab(self.bounds.center()),
                        Action::Send(Message::SwitchToClient),
                    ];
                }
                Vec::new()
            }
            RawEvent::Key { scan_code, pressed } => {
                let emergency = self.emergency.feed(scan_code, pressed);
                let lock = self.lock.feed(scan_code, pressed);
                if emergency {
                    return self.stop_remote(true);
                }
                if lock {
                    // Primero se devuelve el control (el cliente suelta sus teclas) y luego se bloquea.
                    let mut actions = self.stop_remote(true);
                    if client_connected {
                        actions.push(Action::Send(Message::Lock));
                    }
                    actions.push(Action::LockLocal);
                    return actions;
                }
                self.forward(Message::Key { scan_code, pressed })
            }
            RawEvent::Motion { dx, dy } => self.forward(Message::MouseMove { dx, dy }),
            RawEvent::Button { button, pressed } => {
                self.forward(Message::MouseButton { button, pressed })
            }
            RawEvent::Scroll { dx, dy } => self.forward(Message::MouseScroll { dx, dy }),
        }
    }

    /// El cliente ha devuelto el control con su `SwitchToServer`.
    pub fn on_client_switch_to_server(&mut self) -> Vec<Action> {
        self.stop_remote(false)
    }

    /// El cliente se ha desconectado (o se ha sustituido).
    pub fn on_remote_ended(&mut self) -> Vec<Action> {
        self.stop_remote(false)
    }

    fn forward(&self, msg: Message) -> Vec<Action> {
        if self.remote {
            vec![Action::Send(msg)]
        } else {
            Vec::new()
        }
    }

    fn stop_remote(&mut self, notify_client: bool) -> Vec<Action> {
        if !self.remote {
            return Vec::new();
        }
        self.remote = false;
        let mut actions = vec![Action::Release(inset_from(
            self.last,
            self.edge,
            self.bounds,
        ))];
        if notify_client {
            actions.push(Action::Send(Message::SwitchToServer));
        }
        actions
    }
}

/// Efecto que debe ejecutar el cliente.
#[derive(Debug, Clone, PartialEq)]
pub enum ClientAction {
    /// Coloca el cursor del cliente en el punto indicado.
    Warp(Point),
    /// Suelta todas las teclas y botones pulsados.
    ReleaseAll,
    /// Envía un mensaje al servidor.
    Send(Message),
}

/// Estado del cliente: `Idle` (no recibe entrada) o `Active` (recibe entrada del servidor).
#[derive(Debug)]
pub struct ClientMachine {
    return_edge: Edge,
    bounds: Rect,
    active: bool,
}

impl ClientMachine {
    /// `return_edge`: borde de este equipo por el que se devuelve el control al servidor.
    pub fn new(return_edge: Edge, bounds: Rect) -> Self {
        Self {
            return_edge,
            bounds,
            active: false,
        }
    }

    /// Solo se aplica la entrada del servidor mientras el cliente está activo.
    pub fn accepts_input(&self) -> bool {
        self.active
    }

    /// `true` mientras el servidor tiene el control de este equipo.
    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn on_switch_to_client(&mut self, cursor: Point) -> Vec<ClientAction> {
        self.active = true;
        vec![ClientAction::Warp(inset_from(
            cursor,
            self.return_edge,
            self.bounds,
        ))]
    }

    /// El servidor retira el control (o ha liberado la captura por emergencia).
    pub fn on_switch_to_server(&mut self) -> Vec<ClientAction> {
        self.active = false;
        vec![ClientAction::ReleaseAll]
    }

    /// Llamar tras aplicar un movimiento, con la posición actual del cursor.
    pub fn after_move(&mut self, cursor: Point) -> Vec<ClientAction> {
        if self.active && at_edge(cursor, self.return_edge, self.bounds) {
            self.active = false;
            return vec![
                ClientAction::ReleaseAll,
                ClientAction::Send(Message::SwitchToServer),
            ];
        }
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Rect = Rect {
        left: 0.0,
        top: 0.0,
        right: 1920.0,
        bottom: 1080.0,
    };

    fn at(x: f64, y: f64) -> RawEvent {
        RawEvent::Position(Point { x, y })
    }

    #[test]
    fn reaching_edge_grabs_and_switches_to_client() {
        let mut m = ServerMachine::new(Edge::Right, SCREEN);
        let actions = m.on_raw(at(1919.0, 300.0), true);
        assert_eq!(
            actions,
            vec![
                Action::Grab(SCREEN.center()),
                Action::Send(Message::SwitchToClient)
            ]
        );
        assert!(m.is_remote());
    }

    #[test]
    fn edge_without_client_does_nothing() {
        let mut m = ServerMachine::new(Edge::Right, SCREEN);
        assert!(m.on_raw(at(1919.0, 300.0), false).is_empty());
        assert!(!m.is_remote());
    }

    #[test]
    fn positions_away_from_edge_do_nothing() {
        let mut m = ServerMachine::new(Edge::Right, SCREEN);
        assert!(m.on_raw(at(500.0, 300.0), true).is_empty());
        assert!(!m.is_remote());
    }

    #[test]
    fn input_is_forwarded_only_when_remote() {
        let mut m = ServerMachine::new(Edge::Right, SCREEN);
        assert!(m
            .on_raw(RawEvent::Motion { dx: 3.0, dy: 0.0 }, true)
            .is_empty());

        m.on_raw(at(1919.0, 300.0), true);
        assert_eq!(
            m.on_raw(RawEvent::Motion { dx: 3.0, dy: -1.0 }, true),
            vec![Action::Send(Message::MouseMove { dx: 3.0, dy: -1.0 })]
        );
        assert_eq!(
            m.on_raw(
                RawEvent::Button {
                    button: 0,
                    pressed: true
                },
                true
            ),
            vec![Action::Send(Message::MouseButton {
                button: 0,
                pressed: true
            })]
        );
        assert_eq!(
            m.on_raw(RawEvent::Scroll { dx: 0.0, dy: 1.0 }, true),
            vec![Action::Send(Message::MouseScroll { dx: 0.0, dy: 1.0 })]
        );
        assert_eq!(
            m.on_raw(
                RawEvent::Key {
                    scan_code: 30,
                    pressed: true
                },
                true
            ),
            vec![Action::Send(Message::Key {
                scan_code: 30,
                pressed: true
            })]
        );
    }

    #[test]
    fn client_returning_control_releases_inside_the_screen() {
        let mut m = ServerMachine::new(Edge::Right, SCREEN);
        m.on_raw(at(1919.0, 300.0), true);
        let actions = m.on_client_switch_to_server();
        assert_eq!(
            actions,
            vec![Action::Release(Point {
                x: 1919.0 - 20.0,
                y: 300.0
            })]
        );
        assert!(!m.is_remote());
    }

    #[test]
    fn emergency_combo_releases_and_tells_client() {
        let mut m = ServerMachine::new(Edge::Right, SCREEN);
        m.on_raw(at(1919.0, 300.0), true);
        for code in [29, 56, 42] {
            m.on_raw(
                RawEvent::Key {
                    scan_code: code,
                    pressed: true,
                },
                true,
            );
        }
        let actions = m.on_raw(
            RawEvent::Key {
                scan_code: 1,
                pressed: true,
            },
            true,
        );
        assert_eq!(
            actions,
            vec![
                Action::Release(Point {
                    x: 1919.0 - 20.0,
                    y: 300.0
                }),
                Action::Send(Message::SwitchToServer),
            ]
        );
        assert!(!m.is_remote());
    }

    fn press(m: &mut ServerMachine, codes: &[u32], connected: bool) -> Vec<Action> {
        let mut last = Vec::new();
        for &c in codes {
            last = m.on_raw(
                RawEvent::Key {
                    scan_code: c,
                    pressed: true,
                },
                connected,
            );
        }
        last
    }

    #[test]
    fn lock_combo_locks_both_computers() {
        let mut m = ServerMachine::new(Edge::Right, SCREEN);
        let actions = press(&mut m, &[29, 56, 42, 38], true);
        assert_eq!(
            actions,
            vec![Action::Send(Message::Lock), Action::LockLocal]
        );
    }

    #[test]
    fn lock_combo_while_remote_returns_control_first() {
        let mut m = ServerMachine::new(Edge::Right, SCREEN);
        m.on_raw(at(1919.0, 300.0), true);
        let actions = press(&mut m, &[29, 56, 42, 38], true);
        assert!(matches!(actions[0], Action::Release(_)));
        assert_eq!(actions[1], Action::Send(Message::SwitchToServer));
        assert_eq!(actions[2], Action::Send(Message::Lock));
        assert_eq!(actions[3], Action::LockLocal);
        assert!(!m.is_remote());
    }

    #[test]
    fn lock_combo_without_client_only_locks_here() {
        let mut m = ServerMachine::new(Edge::Right, SCREEN);
        assert_eq!(
            press(&mut m, &[29, 56, 42, 38], false),
            vec![Action::LockLocal]
        );
    }

    #[test]
    fn remote_ended_releases_without_notifying() {
        let mut m = ServerMachine::new(Edge::Left, SCREEN);
        m.on_raw(at(0.0, 100.0), true);
        assert_eq!(
            m.on_remote_ended(),
            vec![Action::Release(Point { x: 20.0, y: 100.0 })]
        );
        assert!(m.on_remote_ended().is_empty());
    }

    #[test]
    fn client_switch_to_client_warps_inside_return_edge() {
        let mut c = ClientMachine::new(Edge::Left, SCREEN);
        let actions = c.on_switch_to_client(Point { x: 0.0, y: 400.0 });
        assert_eq!(
            actions,
            vec![ClientAction::Warp(Point { x: 20.0, y: 400.0 })]
        );
        assert!(c.accepts_input());
    }

    #[test]
    fn client_returns_control_when_cursor_hits_return_edge() {
        let mut c = ClientMachine::new(Edge::Left, SCREEN);
        c.on_switch_to_client(Point { x: 20.0, y: 400.0 });
        assert!(c.after_move(Point { x: 300.0, y: 400.0 }).is_empty());
        assert_eq!(
            c.after_move(Point { x: 0.0, y: 400.0 }),
            vec![
                ClientAction::ReleaseAll,
                ClientAction::Send(Message::SwitchToServer)
            ]
        );
        assert!(!c.accepts_input());
    }

    #[test]
    fn client_ignores_input_when_idle() {
        let mut c = ClientMachine::new(Edge::Left, SCREEN);
        assert!(!c.accepts_input());
        assert!(c.after_move(Point { x: 0.0, y: 0.0 }).is_empty());
    }

    #[test]
    fn switch_to_server_releases_everything() {
        let mut c = ClientMachine::new(Edge::Left, SCREEN);
        c.on_switch_to_client(Point { x: 500.0, y: 500.0 });
        assert_eq!(c.on_switch_to_server(), vec![ClientAction::ReleaseAll]);
        assert!(!c.accepts_input());
    }
}
