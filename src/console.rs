//! Consola en Windows.
//!
//! El ejecutable de release se compila como aplicación gráfica, para que al abrirlo con doble clic
//! no aparezca una terminal. Si se lanza desde una terminal (modo línea de comandos), esta función
//! la vuelve a conectar para que los mensajes se vean. En el resto de plataformas no hace nada.

#[cfg(windows)]
pub fn attach_parent() {
    use std::{fs::OpenOptions, os::windows::io::IntoRawHandle};

    use windows::Win32::{
        Foundation::HANDLE,
        System::Console::{
            AttachConsole, SetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
        },
    };

    // SAFETY: sin precondiciones; falla sin efecto si no hay consola padre (doble clic) o si el
    // proceso ya tiene una (compilación de depuración).
    if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) }.is_err() {
        return;
    }
    for std_handle in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        if let Ok(console) = OpenOptions::new().write(true).open("CONOUT$") {
            // El manejador pasa a ser del proceso: se queda abierto hasta que termina.
            let handle = HANDLE(console.into_raw_handle());
            // SAFETY: `handle` es un manejador de consola válido que ya no tiene otro dueño.
            let _ = unsafe { SetStdHandle(std_handle, handle) };
        }
    }
}

#[cfg(not(windows))]
pub fn attach_parent() {}
