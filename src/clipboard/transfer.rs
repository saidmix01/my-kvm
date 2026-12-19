//! Transferencia de archivos copiados en el portapapeles.
//!
//! El emisor trocea cada archivo en mensajes `FileStart`, `FileChunk` y `FileEnd`,
//! y cierra el conjunto con `FilesDone`. Las carpetas se envían entero: cada archivo lleva su ruta
//! relativa (`carpeta/sub/archivo.txt`, siempre con `/`) y el receptor recrea la estructura.
//! El receptor escribe en una carpeta propia, sin sobrescribir nada, y comprueba tamaños y límites
//! en cada paso. Cualquier error aborta el conjunto actual; el programa sigue funcionando.
//!
//! Los trozos no se acumulan en memoria: el emisor espera a que la red vaya vaciando lo enviado
//! (ver `note_written`), así que el tamaño máximo no depende de la memoria disponible.

use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicI64, Ordering},
    thread::sleep,
    time::{Duration, Instant},
};

use crate::protocol::Message;

/// Tamaño de cada trozo de archivo en la red.
pub const CHUNK_BYTES: usize = 512 * 1024;
/// Número máximo de archivos por copia (contando los de dentro de las carpetas).
pub const MAX_FILES: usize = 1000;
/// Bytes máximos por copia.
pub const MAX_TOTAL_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Niveles máximos de carpetas anidadas.
const MAX_DEPTH: usize = 16;
/// Bytes enviados a la cola de red que aún no se han escrito en el socket. El emisor espera si se supera.
const MAX_IN_FLIGHT: i64 = 8 * 1024 * 1024;
/// Si la red no avanza en este tiempo, el envío se cancela.
const STALL_TIMEOUT: Duration = Duration::from_secs(30);

static IN_FLIGHT: AtomicI64 = AtomicI64::new(0);

/// La capa de red avisa de que ha escrito `bytes` de un trozo de archivo.
pub fn note_written(bytes: usize) {
    IN_FLIGHT.fetch_sub(bytes as i64, Ordering::Relaxed);
}

/// Espera a que la red deje sitio antes de encolar otro trozo.
fn wait_for_room() -> Result<(), TransferError> {
    let started = Instant::now();
    while IN_FLIGHT.load(Ordering::Relaxed) > MAX_IN_FLIGHT {
        if started.elapsed() > STALL_TIMEOUT {
            return Err(TransferError::Protocol(
                "la red no avanza: envío cancelado".into(),
            ));
        }
        sleep(Duration::from_millis(5));
    }
    Ok(())
}
/// Longitud máxima del nombre de archivo recibido, en bytes.
const MAX_NAME_BYTES: usize = 200;

#[derive(Debug)]
pub enum TransferError {
    /// Se supera un límite de tamaño o de número de archivos.
    Limit(String),
    /// El otro extremo envía algo inconsistente o inesperado.
    Protocol(String),
    /// Error de lectura o escritura en disco.
    Io(io::Error),
}

impl std::fmt::Display for TransferError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Limit(msg) => write!(
                f,
                "{}: {msg}",
                crate::i18n::pick("límite de transferencia", "transfer limit")
            ),
            Self::Protocol(msg) => write!(
                f,
                "{}: {msg}",
                crate::i18n::pick("transferencia inconsistente", "inconsistent transfer")
            ),
            Self::Io(e) => write!(
                f,
                "{}: {e}",
                crate::i18n::pick("error de archivo", "file error")
            ),
        }
    }
}

impl std::error::Error for TransferError {}

impl From<io::Error> for TransferError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Envía `paths` como mensajes de transferencia. `send` devuelve `false` si el canal se ha cerrado.
pub fn send_files(
    paths: &[PathBuf],
    mut send: impl FnMut(Message) -> bool,
) -> Result<(), TransferError> {
    if paths.is_empty() {
        return Err(TransferError::Protocol("no hay archivos que enviar".into()));
    }
    if paths.len() > MAX_FILES {
        return Err(TransferError::Limit(format!(
            "{} archivos; el máximo es {MAX_FILES}",
            paths.len()
        )));
    }

    // Se comprueba todo antes de enviar nada para no dejar al receptor a medias.
    let entries = collect(paths)?;
    let total: u64 = entries.iter().map(|e| e.size).sum();
    if total > MAX_TOTAL_BYTES {
        return Err(TransferError::Limit(format!(
            "{total} bytes; el máximo es {MAX_TOTAL_BYTES}"
        )));
    }

    IN_FLIGHT.store(0, Ordering::Relaxed);
    let closed = || TransferError::Protocol("el canal de red se ha cerrado".into());
    for (index, entry) in entries.iter().enumerate() {
        let id = index as u32;
        if !send(Message::FileStart {
            id,
            name: entry.name.clone(),
            size: entry.size,
        }) {
            return Err(closed());
        }

        // Solo se envían los `size` bytes anunciados, aunque el archivo haya crecido mientras tanto.
        let mut file = File::open(&entry.path)?.take(entry.size);
        let mut buf = vec![0u8; CHUNK_BYTES];
        let mut sent = 0u64;
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            sent += n as u64;
            wait_for_room()?;
            IN_FLIGHT.fetch_add(n as i64, Ordering::Relaxed);
            if !send(Message::FileChunk {
                id,
                data: buf[..n].to_vec(),
            }) {
                return Err(closed());
            }
        }
        if sent != entry.size {
            return Err(TransferError::Io(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!(
                    "{} cambió de tamaño mientras se enviaba",
                    entry.path.display()
                ),
            )));
        }
        if !send(Message::FileEnd { id }) {
            return Err(closed());
        }
    }

    if !send(Message::FilesDone {
        count: entries.len() as u32,
    }) {
        return Err(closed());
    }
    Ok(())
}

/// Archivo concreto que se enviará, con el nombre (y la ruta relativa) con que llegará.
struct Entry {
    path: PathBuf,
    name: String,
    size: u64,
}

/// Convierte la selección (archivos y carpetas) en la lista plana de archivos a enviar.
fn collect(paths: &[PathBuf]) -> Result<Vec<Entry>, TransferError> {
    let mut out = Vec::new();
    for path in paths {
        let meta = fs::metadata(path)?;
        let name = file_name(path)?;
        if meta.is_file() {
            push_entry(&mut out, path.clone(), name, meta.len())?;
        } else if meta.is_dir() {
            walk(path, &name, 1, &mut out)?;
        } else {
            return Err(TransferError::Limit(format!(
                "{} no es un archivo ni una carpeta",
                path.display()
            )));
        }
    }
    Ok(out)
}

fn push_entry(
    out: &mut Vec<Entry>,
    path: PathBuf,
    name: String,
    size: u64,
) -> Result<(), TransferError> {
    if out.len() >= MAX_FILES {
        return Err(TransferError::Limit(format!(
            "más de {MAX_FILES} archivos en la copia"
        )));
    }
    out.push(Entry { path, name, size });
    Ok(())
}

/// Recorre una carpeta. Los enlaces simbólicos se omiten y las carpetas vacías no se envían.
fn walk(dir: &Path, prefix: &str, depth: usize, out: &mut Vec<Entry>) -> Result<(), TransferError> {
    if depth > MAX_DEPTH {
        return Err(TransferError::Limit(format!(
            "carpetas anidadas a más de {MAX_DEPTH} niveles"
        )));
    }
    let mut children: Vec<_> = fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    children.sort_by_key(fs::DirEntry::file_name);
    for child in children {
        let kind = child.file_type()?;
        if kind.is_symlink() {
            continue;
        }
        let path = child.path();
        let name = format!("{prefix}/{}", file_name(&path)?);
        if kind.is_dir() {
            walk(&path, &name, depth + 1, out)?;
        } else if kind.is_file() {
            push_entry(out, path, name, child.metadata()?.len())?;
        }
    }
    Ok(())
}

fn file_name(path: &Path) -> Result<String, TransferError> {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned)
        .ok_or_else(|| TransferError::Protocol(format!("nombre no UTF-8: {}", path.display())))
}

/// Archivo que se está recibiendo en este momento.
struct Incoming {
    id: u32,
    file: File,
    path: PathBuf,
    size: u64,
    written: u64,
    /// Elemento de primer nivel que hay que dejar en el portapapeles si este archivo es suelto.
    /// Los archivos dentro de una carpeta cuentan a través de la carpeta.
    top: Option<PathBuf>,
}

/// Recibe un conjunto de archivos y carpetas y los guarda en `dir`.
pub struct Receiver {
    dir: PathBuf,
    current: Option<Incoming>,
    /// Elementos de primer nivel ya completos (archivos sueltos y carpetas).
    top: Vec<PathBuf>,
    /// Carpetas de primer nivel creadas en este conjunto, por su nombre original.
    roots: HashMap<String, PathBuf>,
    files_done: usize,
    reserved: u64,
}

impl Receiver {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            current: None,
            top: Vec::new(),
            roots: HashMap::new(),
            files_done: 0,
            reserved: 0,
        }
    }

    /// Abre un archivo nuevo. Un archivo incompleto anterior se descarta.
    /// `name` puede llevar una ruta relativa con `/` para archivos dentro de carpetas.
    pub fn start(&mut self, id: u32, name: &str, size: u64) -> Result<(), TransferError> {
        self.abort_current();
        if self.files_done >= MAX_FILES {
            return Err(TransferError::Limit(format!(
                "más de {MAX_FILES} archivos en una copia"
            )));
        }
        if self.reserved.saturating_add(size) > MAX_TOTAL_BYTES {
            return Err(TransferError::Limit(format!(
                "más de {MAX_TOTAL_BYTES} bytes en una copia"
            )));
        }
        let parts = sanitize_path(name)
            .ok_or_else(|| TransferError::Protocol(format!("nombre no válido: {name:?}")))?;
        fs::create_dir_all(&self.dir)?;

        let (path, file, top) = if parts.len() == 1 {
            let (path, file) = create_unique(&self.dir, &parts[0])?;
            (path.clone(), file, Some(path))
        } else {
            let root = match self.roots.get(&parts[0]) {
                Some(root) => root.clone(),
                None => {
                    let root = create_unique_dir(&self.dir, &parts[0])?;
                    self.roots.insert(parts[0].clone(), root.clone());
                    self.top.push(root.clone());
                    root
                }
            };
            let mut parent = root;
            for part in &parts[1..parts.len() - 1] {
                parent.push(part);
            }
            fs::create_dir_all(&parent)?;
            let (path, file) = create_unique(&parent, &parts[parts.len() - 1])?;
            (path, file, None)
        };
        self.reserved += size;
        self.current = Some(Incoming {
            id,
            file,
            path,
            size,
            written: 0,
            top,
        });
        Ok(())
    }

    /// Escribe un trozo del archivo abierto.
    pub fn chunk(&mut self, id: u32, data: &[u8]) -> Result<(), TransferError> {
        let cur = self
            .current
            .as_mut()
            .filter(|c| c.id == id)
            .ok_or_else(|| TransferError::Protocol("trozo sin archivo abierto".into()))?;
        let written = cur.written + data.len() as u64;
        if written > cur.size {
            return Err(TransferError::Protocol(
                "el archivo tiene más datos de los anunciados".into(),
            ));
        }
        cur.file.write_all(data)?;
        cur.written = written;
        Ok(())
    }

    /// Cierra el archivo abierto y comprueba que llegaron todos sus bytes.
    pub fn end(&mut self, id: u32) -> Result<(), TransferError> {
        match self.current.take() {
            Some(cur) if cur.id == id => {
                if cur.written != cur.size {
                    let _ = fs::remove_file(&cur.path);
                    return Err(TransferError::Protocol(
                        "el archivo llegó incompleto".into(),
                    ));
                }
                self.files_done += 1;
                if let Some(top) = cur.top {
                    self.top.push(top);
                }
                Ok(())
            }
            other => {
                self.current = other;
                Err(TransferError::Protocol("fin de archivo inesperado".into()))
            }
        }
    }

    /// Cierra el conjunto. Devuelve los elementos de primer nivel (archivos y carpetas) si el
    /// número de archivos coincide con el anunciado.
    pub fn finish(&mut self, count: u32) -> Result<Vec<PathBuf>, TransferError> {
        self.abort_current();
        let paths = std::mem::take(&mut self.top);
        let received = std::mem::take(&mut self.files_done);
        self.roots.clear();
        self.reserved = 0;
        if received != count as usize {
            return Err(TransferError::Protocol(format!(
                "se anunciaron {count} archivos y llegaron {received}"
            )));
        }
        Ok(paths)
    }

    /// Descarta el conjunto en curso tras un error. Los archivos ya completos se conservan en disco.
    pub fn reset(&mut self) {
        self.abort_current();
        self.top.clear();
        self.roots.clear();
        self.files_done = 0;
        self.reserved = 0;
    }

    fn abort_current(&mut self) {
        if let Some(cur) = self.current.take() {
            self.reserved = self.reserved.saturating_sub(cur.size);
            drop(cur.file);
            let _ = fs::remove_file(&cur.path);
        }
    }
}

/// Parte una ruta relativa recibida (con `/` o `\`) en componentes seguros. `None` si algún
/// componente es `..` o queda vacío, o si hay demasiados niveles.
pub fn sanitize_path(name: &str) -> Option<Vec<String>> {
    let mut parts = Vec::new();
    for raw in name.split(['/', '\\']) {
        if raw.is_empty() || raw == "." {
            continue;
        }
        if raw == ".." {
            return None;
        }
        parts.push(sanitize_name(raw)?);
    }
    if parts.is_empty() || parts.len() > MAX_DEPTH {
        return None;
    }
    Some(parts)
}

/// Crea una carpeta nueva en `dir`. Si el nombre ya existe, añade « (1)», « (2)»…
fn create_unique_dir(dir: &Path, name: &str) -> io::Result<PathBuf> {
    for n in 0..1000 {
        let candidate = if n == 0 {
            name.to_string()
        } else {
            format!("{name} ({n})")
        };
        let path = dir.join(&candidate);
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "demasiadas carpetas con el mismo nombre",
    ))
}

/// Deja solo el nombre base, sin separadores ni caracteres problemáticos. `None` si no queda nada usable.
pub fn sanitize_name(name: &str) -> Option<String> {
    let base = name.rsplit(['/', '\\']).next()?;
    let cleaned: String = base
        .chars()
        .filter(|c| !c.is_control() && !"<>:\"|?*".contains(*c))
        .collect();
    let mut out = cleaned.trim().trim_end_matches(['.', ' ']).to_string();
    if out.is_empty() || out == "." || out == ".." {
        return None;
    }
    if is_windows_reserved(&out) {
        out.insert(0, '_');
    }
    while out.len() > MAX_NAME_BYTES {
        out.pop();
    }
    Some(out)
}

/// Nombres de dispositivo reservados en Windows (sin distinguir mayúsculas, con o sin extensión).
fn is_windows_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Crea un archivo nuevo en `dir`. Si el nombre ya existe, añade « (1)», « (2)»…
fn create_unique(dir: &Path, name: &str) -> io::Result<(PathBuf, File)> {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    for n in 0..1000 {
        let candidate = if n == 0 {
            name.to_string()
        } else {
            format!("{stem} ({n}){ext}")
        };
        let path = dir.join(&candidate);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "demasiados archivos con el mismo nombre",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Carpeta temporal única por test. Se borra al empezar, no al terminar, para poder inspeccionarla.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("my-kvm-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_file(path: &Path, bytes: &[u8]) {
        fs::write(path, bytes).unwrap();
    }

    /// Envía los archivos y los entrega al receptor en el mismo orden.
    fn transfer(paths: &[PathBuf], receiver: &mut Receiver) -> Result<Vec<PathBuf>, TransferError> {
        let mut messages = Vec::new();
        send_files(paths, |m| {
            messages.push(m);
            true
        })?;
        for m in messages {
            match m {
                Message::FileStart { id, name, size } => receiver.start(id, &name, size)?,
                Message::FileChunk { id, data } => receiver.chunk(id, &data)?,
                Message::FileEnd { id } => receiver.end(id)?,
                Message::FilesDone { count } => return receiver.finish(count),
                other => panic!("mensaje inesperado: {other:?}"),
            }
        }
        panic!("faltaba FilesDone");
    }

    #[test]
    fn sanitize_keeps_only_the_base_name() {
        assert_eq!(sanitize_name("../../etc/passwd").as_deref(), Some("passwd"));
        assert_eq!(sanitize_name("C:\\users\\y.txt").as_deref(), Some("y.txt"));
        assert_eq!(sanitize_name("a<b>c.txt").as_deref(), Some("abc.txt"));
        assert_eq!(sanitize_name("..").as_deref(), None);
        assert_eq!(sanitize_name("").as_deref(), None);
        assert_eq!(sanitize_name("   ").as_deref(), None);
    }

    #[test]
    fn sanitize_limits_the_length() {
        let long = "a".repeat(500);
        assert_eq!(sanitize_name(&long).unwrap().len(), MAX_NAME_BYTES);
    }

    #[test]
    fn roundtrip_keeps_content_across_chunks() {
        let src = scratch("roundtrip-src");
        let dst = scratch("roundtrip-dst");
        let data: Vec<u8> = (0..CHUNK_BYTES * 2 + 17).map(|i| (i % 251) as u8).collect();
        let path = src.join("grande.bin");
        write_file(&path, &data);

        let mut receiver = Receiver::new(dst.clone());
        let received = transfer(std::slice::from_ref(&path), &mut receiver).unwrap();

        assert_eq!(received.len(), 1);
        assert_eq!(fs::read(&received[0]).unwrap(), data);
    }

    #[test]
    fn name_collisions_never_overwrite() {
        let src = scratch("collision-src");
        let dst = scratch("collision-dst");
        let a = src.join("a").join("informe.txt");
        let b = src.join("b").join("informe.txt");
        fs::create_dir_all(a.parent().unwrap()).unwrap();
        fs::create_dir_all(b.parent().unwrap()).unwrap();
        write_file(&a, b"primero");
        write_file(&b, b"segundo");

        let mut receiver = Receiver::new(dst);
        let received = transfer(&[a, b], &mut receiver).unwrap();

        assert_eq!(fs::read(&received[0]).unwrap(), b"primero");
        assert_eq!(fs::read(&received[1]).unwrap(), b"segundo");
        assert!(received[1]
            .file_name()
            .unwrap()
            .to_string_lossy()
            .contains("(1)"));
    }

    #[test]
    fn extra_bytes_beyond_announced_size_are_rejected() {
        let dst = scratch("extra");
        let mut receiver = Receiver::new(dst);
        receiver.start(0, "x.txt", 3).unwrap();
        assert!(matches!(
            receiver.chunk(0, b"abcd"),
            Err(TransferError::Protocol(_))
        ));
    }

    #[test]
    fn early_end_is_rejected_and_removes_the_file() {
        let dst = scratch("early");
        let mut receiver = Receiver::new(dst.clone());
        receiver.start(0, "x.txt", 10).unwrap();
        receiver.chunk(0, b"abc").unwrap();
        assert!(matches!(receiver.end(0), Err(TransferError::Protocol(_))));
        assert!(!dst.join("x.txt").exists());
    }

    #[test]
    fn oversized_total_is_refused_before_writing() {
        let dst = scratch("limit");
        let mut receiver = Receiver::new(dst);
        assert!(matches!(
            receiver.start(0, "x.bin", MAX_TOTAL_BYTES + 1),
            Err(TransferError::Limit(_))
        ));
    }

    #[test]
    fn too_many_files_are_refused_before_touching_disk() {
        let paths: Vec<PathBuf> = (0..=MAX_FILES)
            .map(|i| PathBuf::from(format!("/no/{i}")))
            .collect();
        assert!(matches!(
            send_files(&paths, |_| true),
            Err(TransferError::Limit(_))
        ));
    }

    #[test]
    fn folders_are_sent_with_their_structure() {
        let src = scratch("folder-src");
        let dst = scratch("folder-dst");
        let root = src.join("proyecto");
        fs::create_dir_all(root.join("sub").join("hondo")).unwrap();
        write_file(&root.join("a.txt"), b"uno");
        write_file(&root.join("sub").join("b.txt"), b"dos");
        write_file(&root.join("sub").join("hondo").join("c.txt"), b"tres");
        let suelto = src.join("suelto.txt");
        write_file(&suelto, b"cuatro");

        let mut receiver = Receiver::new(dst);
        let received = transfer(&[root, suelto], &mut receiver).unwrap();

        // Solo los elementos de primer nivel van al portapapeles: la carpeta y el archivo suelto.
        assert_eq!(received.len(), 2);
        let folder = received.iter().find(|p| p.is_dir()).unwrap();
        assert_eq!(fs::read(folder.join("a.txt")).unwrap(), b"uno");
        assert_eq!(fs::read(folder.join("sub").join("b.txt")).unwrap(), b"dos");
        assert_eq!(
            fs::read(folder.join("sub").join("hondo").join("c.txt")).unwrap(),
            b"tres"
        );
        assert!(received.iter().any(|p| p.is_file()));
    }

    #[test]
    fn folder_name_collisions_get_a_new_folder() {
        let src = scratch("foldercol-src");
        let dst = scratch("foldercol-dst");
        let root = src.join("datos");
        fs::create_dir_all(&root).unwrap();
        write_file(&root.join("x.txt"), b"x");

        let mut receiver = Receiver::new(dst);
        let first = transfer(std::slice::from_ref(&root), &mut receiver).unwrap();
        let second = transfer(std::slice::from_ref(&root), &mut receiver).unwrap();
        assert_ne!(first[0], second[0]);
        assert!(second[0].join("x.txt").is_file());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_inside_folders_are_skipped() {
        let src = scratch("symlink-src");
        let root = src.join("c");
        fs::create_dir_all(&root).unwrap();
        write_file(&root.join("real.txt"), b"r");
        std::os::unix::fs::symlink(root.join("real.txt"), root.join("enlace.txt")).unwrap();
        let mut names = Vec::new();
        send_files(&[root], |m| {
            if let Message::FileStart { name, .. } = m {
                names.push(name);
            }
            true
        })
        .unwrap();
        assert_eq!(names, vec!["c/real.txt"]);
    }

    #[test]
    fn hostile_paths_cannot_escape_the_receive_folder() {
        assert_eq!(sanitize_path("a/../../etc"), None);
        assert_eq!(sanitize_path("../x"), None);
        assert_eq!(sanitize_path("/"), None);
        assert_eq!(
            sanitize_path("a\\b/./c.txt"),
            Some(vec!["a".into(), "b".into(), "c.txt".into()])
        );
        let deep = vec!["d"; MAX_DEPTH + 1].join("/");
        assert_eq!(sanitize_path(&deep), None);
        let dst = scratch("hostile-dst");
        let mut receiver = Receiver::new(dst);
        assert!(receiver.start(0, "a/../../fuera.txt", 1).is_err());
    }

    #[test]
    fn closed_channel_stops_sending() {
        let src = scratch("closed-src");
        let path = src.join("x.txt");
        write_file(&path, b"hola");
        assert!(matches!(
            send_files(&[path], |_| false),
            Err(TransferError::Protocol(_))
        ));
    }

    #[test]
    fn windows_reserved_names_are_prefixed() {
        assert_eq!(sanitize_name("CON").as_deref(), Some("_CON"));
        assert_eq!(sanitize_name("nul.txt").as_deref(), Some("_nul.txt"));
        assert_eq!(sanitize_name("COM1.log").as_deref(), Some("_COM1.log"));
        assert_eq!(
            sanitize_name("conector.txt").as_deref(),
            Some("conector.txt")
        );
    }

    #[test]
    fn aborted_file_releases_reserved_quota() {
        let dst = scratch("aborted-quota");
        let mut receiver = Receiver::new(dst);
        receiver.start(0, "a.bin", MAX_TOTAL_BYTES).unwrap();
        receiver.start(1, "b.bin", MAX_TOTAL_BYTES).unwrap();
    }
}
