//! Lógica pura de sincronización del portapapeles, sin acceso al sistema.
//!
//! `last_hash` guarda el hash del último contenido conocido, sea local o recibido
//! de la red. Así un contenido recibido no se vuelve a enviar y no hay bucles.

use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    path::PathBuf,
};

/// Contenido del portapapeles tal como lo ve la sincronización.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Content<'a> {
    Text(&'a str),
    Image {
        width: u32,
        height: u32,
        rgba: &'a [u8],
    },
    /// Lista de archivos copiados (solo Windows y macOS).
    Files(&'a [PathBuf]),
}

fn hash_of(content: Content) -> u64 {
    let mut hasher = DefaultHasher::new();
    match content {
        // El discriminante evita que un texto y una imagen con los mismos bytes coincidan.
        Content::Text(text) => {
            0u8.hash(&mut hasher);
            text.hash(&mut hasher);
        }
        Content::Image {
            width,
            height,
            rgba,
        } => {
            1u8.hash(&mut hasher);
            width.hash(&mut hasher);
            height.hash(&mut hasher);
            rgba.hash(&mut hasher);
        }
        Content::Files(paths) => {
            2u8.hash(&mut hasher);
            paths.hash(&mut hasher);
        }
    }
    hasher.finish()
}

#[derive(Debug, Default)]
pub struct SyncState {
    last_hash: Option<u64>,
}

impl SyncState {
    /// Registra el contenido local observado. Devuelve `true` solo si cambió respecto al último conocido.
    pub fn observe_local(&mut self, content: Content) -> bool {
        let hash = hash_of(content);
        if self.last_hash == Some(hash) {
            false
        } else {
            self.last_hash = Some(hash);
            true
        }
    }

    /// Marca un contenido recibido de la red como conocido. Debe llamarse ANTES de escribirlo
    /// en el portapapeles, para que la siguiente lectura local no lo reenvíe.
    pub fn mark_remote(&mut self, content: Content) {
        self.last_hash = Some(hash_of(content));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PIXELS: [u8; 8] = [1, 2, 3, 255, 4, 5, 6, 255];

    fn image(rgba: &[u8]) -> Content<'_> {
        Content::Image {
            width: 2,
            height: 1,
            rgba,
        }
    }

    #[test]
    fn first_observation_is_a_change() {
        let mut s = SyncState::default();
        assert!(s.observe_local(Content::Text("hola")));
    }

    #[test]
    fn same_text_is_not_a_change() {
        let mut s = SyncState::default();
        s.observe_local(Content::Text("hola"));
        assert!(!s.observe_local(Content::Text("hola")));
    }

    #[test]
    fn different_text_is_a_change() {
        let mut s = SyncState::default();
        s.observe_local(Content::Text("hola"));
        assert!(s.observe_local(Content::Text("adiós")));
        assert!(!s.observe_local(Content::Text("adiós")));
    }

    #[test]
    fn remote_text_is_not_echoed_back() {
        let mut s = SyncState::default();
        s.observe_local(Content::Text("viejo"));
        s.mark_remote(Content::Text("nuevo"));
        assert!(!s.observe_local(Content::Text("nuevo")));
    }

    #[test]
    fn local_change_after_remote_is_sent() {
        let mut s = SyncState::default();
        s.mark_remote(Content::Text("nuevo"));
        assert!(s.observe_local(Content::Text("otro")));
    }

    #[test]
    fn same_image_is_not_a_change() {
        let mut s = SyncState::default();
        assert!(s.observe_local(image(&PIXELS)));
        assert!(!s.observe_local(image(&PIXELS)));
    }

    #[test]
    fn changed_image_is_a_change() {
        let mut s = SyncState::default();
        s.observe_local(image(&PIXELS));
        let other = [9, 9, 9, 255, 4, 5, 6, 255];
        assert!(s.observe_local(image(&other)));
    }

    #[test]
    fn remote_image_is_not_echoed_back() {
        let mut s = SyncState::default();
        s.observe_local(Content::Text("texto"));
        s.mark_remote(image(&PIXELS));
        assert!(!s.observe_local(image(&PIXELS)));
    }

    #[test]
    fn remote_files_are_not_echoed_back() {
        let mut s = SyncState::default();
        s.observe_local(Content::Text("texto"));
        let paths = [PathBuf::from("/tmp/a.txt")];
        s.mark_remote(Content::Files(&paths));
        assert!(!s.observe_local(Content::Files(&paths)));
    }

    #[test]
    fn text_and_image_with_same_bytes_differ() {
        let mut s = SyncState::default();
        let bytes = b"\x01\x02\x03\x04";
        s.observe_local(Content::Text(std::str::from_utf8(bytes).unwrap()));
        assert!(s.observe_local(Content::Image {
            width: 1,
            height: 1,
            rgba: bytes,
        }));
    }
}
