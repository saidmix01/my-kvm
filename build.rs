//! Incrusta el icono en el ejecutable de Windows (el que se ve en el Explorador y en la barra de tareas).
//!
//! No usa `rc.exe` ni ninguna herramienta externa: genera directamente el archivo de recursos
//! (`.res`) a partir del `.ico` y se lo pasa al enlazador de MSVC, que sabe incorporarlo.

const ICON: &str = "assets/icons/windows/app.ico";

fn main() {
    println!("cargo:rerun-if-changed={ICON}");
    println!("cargo:rerun-if-changed=build.rs");

    #[cfg(windows)]
    embed_icon();
}

#[cfg(windows)]
fn embed_icon() {
    let result = (|| -> Result<std::path::PathBuf, String> {
        let ico = std::fs::read(ICON).map_err(|e| format!("no se pudo leer {ICON}: {e}"))?;
        let res = ico_to_res(&ico)?;
        let out = std::path::PathBuf::from(std::env::var("OUT_DIR").map_err(|e| e.to_string())?)
            .join("app-icon.res");
        std::fs::write(&out, res).map_err(|e| e.to_string())?;
        Ok(out)
    })();

    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "msvc");
    match result {
        Ok(path) if msvc => println!("cargo:rustc-link-arg-bins={}", path.display()),
        Ok(_) => println!(
            "cargo:warning=el icono del .exe solo se incrusta con el compilador MSVC (target *-windows-msvc)"
        ),
        Err(e) => println!("cargo:warning=NO SE PUDO INCRUSTAR EL ICONO en el .exe: {e}"),
    }
}

/// Convierte un `.ico` en un archivo de recursos de Windows (`.res`) con un icono de aplicación.
///
/// Un `.res` es una lista de recursos con cabecera. Aquí hay uno por cada imagen del `.ico`
/// (`RT_ICON`) y uno que las agrupa (`RT_GROUP_ICON`, con id 1: Windows usa el de id más bajo
/// como icono de la aplicación). Es el mismo resultado que daría `rc.exe` con `1 ICON "app.ico"`.
#[cfg_attr(not(windows), allow(dead_code))]
fn ico_to_res(ico: &[u8]) -> Result<Vec<u8>, String> {
    const RT_ICON: u16 = 3;
    const RT_GROUP_ICON: u16 = 14;
    const FLAGS_ICON: u16 = 0x1010;
    const FLAGS_GROUP: u16 = 0x1030;

    let u16_at = |at: usize| -> Result<u16, String> {
        ico.get(at..at + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .ok_or_else(|| "el .ico está truncado".to_string())
    };
    let u32_at = |at: usize| -> Result<u32, String> {
        ico.get(at..at + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .ok_or_else(|| "el .ico está truncado".to_string())
    };

    // Cabecera ICONDIR: reservado (0), tipo (1 = icono), número de imágenes.
    if u16_at(0)? != 0 || u16_at(2)? != 1 {
        return Err("el archivo no es un .ico".into());
    }
    let count = usize::from(u16_at(4)?);
    if count == 0 {
        return Err("el .ico no tiene imágenes".into());
    }

    let mut out = Vec::new();
    // Todo `.res` empieza con un recurso vacío.
    push_resource(&mut out, 0, 0, 0, &[]);

    let mut group = Vec::new();
    group.extend_from_slice(&0u16.to_le_bytes());
    group.extend_from_slice(&1u16.to_le_bytes());
    group.extend_from_slice(&(count as u16).to_le_bytes());

    for index in 0..count {
        // Entrada ICONDIRENTRY de 16 bytes: ancho, alto, colores, reservado, planos, bits,
        // tamaño de la imagen y posición en el archivo.
        let entry = 6 + index * 16;
        let size = u32_at(entry + 8)?;
        let offset = u32_at(entry + 12)? as usize;
        let image = ico
            .get(offset..offset + size as usize)
            .ok_or_else(|| "una imagen del .ico se sale del archivo".to_string())?;
        let id = (index + 1) as u16;
        push_resource(&mut out, RT_ICON, id, FLAGS_ICON, image);

        // En el grupo, los 12 primeros bytes son iguales; el final es el id en vez de la posición.
        group.extend_from_slice(&ico[entry..entry + 12]);
        group.extend_from_slice(&id.to_le_bytes());
    }
    push_resource(&mut out, RT_GROUP_ICON, 1, FLAGS_GROUP, &group);
    Ok(out)
}

/// Añade un recurso con tipo y nombre numéricos y relleno a 4 bytes.
#[cfg_attr(not(windows), allow(dead_code))]
fn push_resource(out: &mut Vec<u8>, kind: u16, id: u16, flags: u16, data: &[u8]) {
    const HEADER_LEN: u32 = 32;
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&HEADER_LEN.to_le_bytes());
    for numeric in [kind, id] {
        out.extend_from_slice(&0xFFFFu16.to_le_bytes());
        out.extend_from_slice(&numeric.to_le_bytes());
    }
    out.extend_from_slice(&0u32.to_le_bytes()); // versión de los datos
    out.extend_from_slice(&flags.to_le_bytes());
    // El recurso vacío inicial no lleva idioma; los demás, inglés (EE. UU.) como hace `rc.exe`.
    let language: u16 = if kind == 0 { 0 } else { 0x0409 };
    out.extend_from_slice(&language.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // versión
    out.extend_from_slice(&0u32.to_le_bytes()); // características
    out.extend_from_slice(data);
    out.resize(out.len().next_multiple_of(4), 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_files_that_are_not_icons() {
        assert!(ico_to_res(b"no soy un ico").is_err());
        assert!(ico_to_res(&[0, 0, 1, 0, 0, 0]).is_err());
    }

    #[test]
    fn real_icon_produces_one_resource_per_image_plus_group() {
        let ico = std::fs::read(ICON).unwrap();
        let count = usize::from(u16::from_le_bytes([ico[4], ico[5]]));
        let res = ico_to_res(&ico).unwrap();
        let mut found = 0;
        let mut at = 0;
        while at < res.len() {
            let size = u32::from_le_bytes(res[at..at + 4].try_into().unwrap()) as usize;
            let header = u32::from_le_bytes(res[at + 4..at + 8].try_into().unwrap()) as usize;
            found += 1;
            at = (at + header + size + 3) & !3;
        }
        assert_eq!(at, res.len());
        assert_eq!(found, 1 + count + 1);
    }
}
