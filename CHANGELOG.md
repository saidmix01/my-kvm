# Changelog / Historial de cambios

Formato: [Keep a Changelog](https://keepachangelog.com/es-ES/1.1.0/) · Versionado:
[SemVer](https://semver.org/lang/es/).

## [Sin publicar]

### Corregido
- macOS: el doble y triple clic no funcionaban al controlar el equipo en remoto.

## [1.0.0] - 2026-12-19

Primera versión.

### Añadido
- Compartir ratón y teclado por la red local entre Windows (servidor) y macOS (cliente).
- Interfaz gráfica de tema claro, con icono en la bandeja del sistema.
- Idioma español o inglés: sigue el idioma del sistema y se puede cambiar en Ajustes.
- Descubrimiento de equipos en la red y emparejamiento con código de seis cifras.
- Cifrado TLS 1.3 con certificado en ambos lados y huellas SHA-256.
- Sincronización del portapapeles (texto e imágenes) y envío de archivos y carpetas arrastrándolos
  a la ventana (se guardan en `Descargas/my-kvm`).
- Teclas multimedia, bloqueo de ambos equipos, atajo de emergencia y modo solo portapapeles.
- Notificaciones de conexión, inicio con el sistema e inicio minimizado.
- Empaquetado de macOS (`.app` y `.dmg`) e icono del `.exe` en Windows.

### Comportamiento
- Cerrar la ventana la oculta en la bandeja; la aplicación solo termina con **Cerrar** en el
  menú del icono de la bandeja.
