//! Lista de archivos del portapapeles del sistema.
//!
//! - Windows: formato `CF_HDROP` (lista de rutas).
//! - macOS: `NSPasteboard` con URLs de archivo.
//! - Otros sistemas: no soportado. Leer devuelve `None` y escribir devuelve un error.

use std::path::PathBuf;

/// Copiar y pegar archivos entre equipos solo está activo en Windows y macOS.
pub const SUPPORTED: bool = cfg!(any(windows, target_os = "macos"));

/// Rutas de los archivos copiados, o `None` si el portapapeles no contiene archivos.
pub fn read() -> Option<Vec<PathBuf>> {
    imp::read()
}

/// Pone las rutas indicadas en el portapapeles como archivos copiados.
pub fn write(paths: &[PathBuf]) -> Result<(), String> {
    if paths.is_empty() {
        return Err("lista de archivos vacía".into());
    }
    imp::write(paths)
}

#[cfg(windows)]
mod imp {
    use std::{mem, os::windows::ffi::OsStrExt, path::PathBuf, ptr};

    use windows::{
        core::BOOL,
        Win32::{
            Foundation::{GlobalFree, HANDLE, POINT},
            System::{
                DataExchange::{
                    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable,
                    OpenClipboard, SetClipboardData,
                },
                Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE},
                Ole::CF_HDROP,
            },
            UI::Shell::{DragQueryFileW, DROPFILES, HDROP},
        },
    };

    const FORMAT: u32 = CF_HDROP.0 as u32;

    /// Portapapeles abierto. Se cierra al soltarlo.
    struct Open;

    impl Open {
        fn new() -> Result<Self, String> {
            // SAFETY: abre el portapapeles del proceso sin ventana propietaria.
            unsafe { OpenClipboard(None) }.map_err(|e| e.to_string())?;
            Ok(Self)
        }
    }

    impl Drop for Open {
        fn drop(&mut self) {
            // SAFETY: cierra el portapapeles abierto por `Open::new`.
            let _ = unsafe { CloseClipboard() };
        }
    }

    pub fn read() -> Option<Vec<PathBuf>> {
        // SAFETY: consulta de formato, sin punteros.
        if unsafe { IsClipboardFormatAvailable(FORMAT) }.is_err() {
            return None;
        }
        let _open = Open::new().ok()?;
        // SAFETY: el identificador pertenece al portapapeles y vale mientras está abierto.
        let handle = unsafe { GetClipboardData(FORMAT) }.ok()?;
        let hdrop = HDROP(handle.0);
        // SAFETY: con índice 0xFFFFFFFF devuelve el número de archivos.
        let count = unsafe { DragQueryFileW(hdrop, u32::MAX, None) };
        let mut paths = Vec::with_capacity(count as usize);
        for index in 0..count {
            // SAFETY: primero se pide la longitud y después se rellena un búfer de ese tamaño.
            let len = unsafe { DragQueryFileW(hdrop, index, None) } as usize;
            let mut buf = vec![0u16; len + 1];
            // SAFETY: el búfer tiene `len + 1` posiciones, incluido el nulo final.
            let copied = unsafe { DragQueryFileW(hdrop, index, Some(buf.as_mut_slice())) } as usize;
            let copied = copied.min(buf.len());
            paths.push(PathBuf::from(String::from_utf16_lossy(&buf[..copied])));
        }
        Some(paths)
    }

    pub fn write(paths: &[PathBuf]) -> Result<(), String> {
        // Lista de rutas UTF-16, cada una terminada en nulo, y la lista entera terminada en otro nulo.
        let mut wide: Vec<u16> = Vec::new();
        for path in paths {
            wide.extend(path.as_os_str().encode_wide());
            wide.push(0);
        }
        wide.push(0);

        let header_len = mem::size_of::<DROPFILES>();
        let total = header_len + wide.len() * mem::size_of::<u16>();
        let header = DROPFILES {
            pFiles: header_len as u32,
            pt: POINT { x: 0, y: 0 },
            fNC: BOOL(0),
            fWide: BOOL(1),
        };

        let _open = Open::new()?;
        // SAFETY: reserva memoria móvil. Si no se entrega al sistema, se libera más abajo.
        let hmem = unsafe { GlobalAlloc(GMEM_MOVEABLE, total) }.map_err(|e| e.to_string())?;
        // SAFETY: bloquea la reserva recién creada; el puntero vale hasta `GlobalUnlock`.
        let dst = unsafe { GlobalLock(hmem) } as *mut u8;
        if dst.is_null() {
            // SAFETY: la reserva todavía es nuestra, así que se libera aquí.
            let _ = unsafe { GlobalFree(Some(hmem)) };
            return Err("no se pudo bloquear la memoria del portapapeles".into());
        }
        // SAFETY: `dst` tiene `total` bytes; la cabecera y la lista caben dentro.
        unsafe {
            ptr::write_unaligned(dst as *mut DROPFILES, header);
            ptr::copy_nonoverlapping(
                wide.as_ptr() as *const u8,
                dst.add(header_len),
                wide.len() * mem::size_of::<u16>(),
            );
            let _ = GlobalUnlock(hmem);
        }

        // SAFETY: vacía el portapapeles abierto por `Open`.
        if let Err(e) = unsafe { EmptyClipboard() } {
            // SAFETY: la reserva todavía es nuestra.
            let _ = unsafe { GlobalFree(Some(hmem)) };
            return Err(e.to_string());
        }
        // SAFETY: tras un SetClipboardData correcto el sistema es dueño de la memoria.
        match unsafe { SetClipboardData(FORMAT, Some(HANDLE(hmem.0))) } {
            Ok(_) => Ok(()),
            Err(e) => {
                // SAFETY: si falla, la memoria sigue siendo nuestra.
                let _ = unsafe { GlobalFree(Some(hmem)) };
                Err(e.to_string())
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::path::PathBuf;

    use objc2::{rc::Retained, runtime::ProtocolObject, ClassType};
    use objc2_app_kit::{NSPasteboard, NSPasteboardWriting};
    use objc2_foundation::{NSArray, NSString, NSURL};

    pub fn read() -> Option<Vec<PathBuf>> {
        let pasteboard = NSPasteboard::generalPasteboard();
        let classes = NSArray::from_slice(&[NSURL::class()]);
        // SAFETY: lectura de objetos de las clases indicadas; el resultado es un array de Objective-C.
        let objects = unsafe { pasteboard.readObjectsForClasses_options(&classes, None) }?;
        let mut paths = Vec::new();
        for object in objects.iter() {
            let Some(url) = object.downcast_ref::<NSURL>() else {
                continue;
            };
            // Las URL web copiadas desde el navegador también llegan como NSURL: solo interesan las de archivo.
            if !url.isFileURL() {
                continue;
            }
            if let Some(path) = url.path() {
                paths.push(PathBuf::from(path.to_string()));
            }
        }
        if paths.is_empty() {
            None
        } else {
            Some(paths)
        }
    }

    pub fn write(paths: &[PathBuf]) -> Result<(), String> {
        let writers: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = paths
            .iter()
            .map(|path| {
                let text = NSString::from_str(&path.to_string_lossy());
                // Se indica si es carpeta para que la URL no tenga que consultar el disco.
                let url = NSURL::fileURLWithPath_isDirectory(&text, path.is_dir());
                ProtocolObject::from_retained(url)
            })
            .collect();
        let array = NSArray::from_retained_slice(&writers);
        let pasteboard = NSPasteboard::generalPasteboard();
        let _ = pasteboard.clearContents();
        if pasteboard.writeObjects(&array) {
            Ok(())
        } else {
            Err("NSPasteboard rechazó las URLs de los archivos".into())
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    use std::path::PathBuf;

    pub fn read() -> Option<Vec<PathBuf>> {
        None
    }

    pub fn write(_paths: &[PathBuf]) -> Result<(), String> {
        Err("copiar archivos no está soportado en esta plataforma".into())
    }
}
