//! Icono en la bandeja del sistema (Windows y macOS).
//!
//! Clic izquierdo o «Mostrar» devuelven la ventana; «Cerrar» termina la aplicación: es la
//! única forma de salir, porque la «X» de la ventana solo la oculta.
//! El icono lleva un punto de color según el estado y el texto emergente lo indica con palabras.
//! En otras plataformas no hay bandeja y `Tray::new` devuelve un error explicativo.

// En Linux los backends de Windows/macOS no existen: el código que solo ellos usan es esperado.
#![cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]

/// Orden que la bandeja envía a la ventana.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    Show,
    Quit,
}

#[cfg(any(windows, target_os = "macos"))]
mod imp {
    use tray_icon::{
        menu::{Menu, MenuEvent, MenuId, MenuItem},
        Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    };

    use super::TrayCommand;
    use crate::status::Status;

    pub struct Tray {
        icon: TrayIcon,
        shown: std::cell::Cell<Option<(Status, bool)>>,
        items: (MenuItem, MenuItem),
        show_id: MenuId,
        quit_id: MenuId,
    }

    impl Tray {
        pub fn new() -> Result<Self, String> {
            let show = MenuItem::new(crate::i18n::pick("Mostrar", "Show"), true, None);
            let quit = MenuItem::new(crate::i18n::pick("Cerrar", "Close"), true, None);
            let menu = Menu::new();
            menu.append_items(&[&show, &quit])
                .map_err(|e| e.to_string())?;

            let icon = icon_for(Status::Disconnected)
                .ok_or_else(|| "no se pudo preparar el icono de la bandeja".to_string())?;
            let tray = TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_tooltip(format!("my-kvm: {}", Status::Disconnected.label()))
                .with_icon(icon)
                .build()
                .map_err(|e| e.to_string())?;

            Ok(Self {
                icon: tray,
                shown: std::cell::Cell::new(Some((Status::Disconnected, crate::i18n::is_en()))),
                show_id: show.id().clone(),
                quit_id: quit.id().clone(),
                items: (show, quit),
            })
        }

        /// Muestra el estado en el icono y en su texto emergente. Solo actúa si cambió.
        pub fn set_status(&self, status: Status) {
            let key = (status, crate::i18n::is_en());
            if self.shown.get() == Some(key) {
                return;
            }
            self.shown.set(Some(key));
            // El idioma pudo cambiar: se actualizan también los textos del menú.
            self.items.0.set_text(crate::i18n::pick("Mostrar", "Show"));
            self.items.1.set_text(crate::i18n::pick("Cerrar", "Close"));
            let _ = self
                .icon
                .set_tooltip(Some(format!("my-kvm: {}", status.label())));
            if let Some(icon) = icon_for(status) {
                let _ = self.icon.set_icon(Some(icon));
            }
        }

        /// Devuelve la próxima orden pendiente, si la hay.
        pub fn poll(&self) -> Option<TrayCommand> {
            while let Ok(event) = TrayIconEvent::receiver().try_recv() {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
                {
                    return Some(TrayCommand::Show);
                }
            }
            while let Ok(event) = MenuEvent::receiver().try_recv() {
                if event.id == self.show_id {
                    return Some(TrayCommand::Show);
                }
                if event.id == self.quit_id {
                    return Some(TrayCommand::Quit);
                }
            }
            None
        }
    }

    /// Color del icono según el estado: gris, turquesa o ámbar (como la ventana).
    fn color_of(status: Status) -> [u8; 3] {
        match status {
            Status::Disconnected => [0x8A, 0x94, 0xA3],
            Status::Connected => [0x64, 0xE5, 0xC8],
            Status::Pairing => [0xFF, 0xB8, 0x4D],
            Status::ControllingRemote => [0xFF, 0xB8, 0x4D],
        }
    }

    /// Icono de la aplicación con un punto del color del estado.
    fn icon_for(status: Status) -> Option<Icon> {
        let image = crate::gui::icon::tray(color_of(status))?;
        Icon::from_rgba(image.data, image.width, image.height).ok()
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    use super::TrayCommand;

    pub struct Tray;

    impl Tray {
        pub fn new() -> Result<Self, String> {
            Err("la bandeja del sistema solo está disponible en Windows y macOS".into())
        }

        pub fn set_status(&self, _status: crate::status::Status) {}

        pub fn poll(&self) -> Option<TrayCommand> {
            None
        }
    }
}

pub use imp::Tray;
