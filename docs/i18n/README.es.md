<div align="center">

# AInteractive

## Tú diriges. La IA lo hace realidad.

**Delega la gestión de los agentes y céntrate en los resultados.**

Dile a tu equipo de IA qué quieres cambiar. AInteractive coordina la planificación, la implementación, la revisión del código y la verificación.

[English](../../README.md) · [한국어](README.ko.md) · [日本語](README.ja.md) · [简体中文](README.zh-CN.md) · **Español**

</div>

AInteractive es una herramienta para macOS que permite pedir cambios de código desde una aplicación web en desarrollo local. Selecciona un elemento, deja un comentario y revisa el resultado en el mismo lugar.

### Planifica → Delega → Revisa

| Paso | Tu parte | Qué hace AInteractive |
| --- | --- | --- |
| Planifica | Selecciona un elemento y describe el cambio. | Recoge la información del elemento y de la página. |
| Delega | Publica un comentario. | Reparte los archivos entre los ejecutores, revisa los cambios y pide correcciones si hace falta. |
| Revisa | Prueba el resultado donde pediste el cambio. | Muestra los archivos modificados y las comprobaciones junto al comentario. |

[Compilar y ejecutar](#compilar-y-ejecutar) · [Conectar tu proyecto](#conectar-tu-proyecto) · [Probar el ejemplo](guide.es.md#probar-el-ejemplo) · [Ver el diagrama de flujo completo](guide.es.md#cómo-funciona)

## Compilar y ejecutar

| Tarea | Requisitos |
| --- | --- |
| Compilar en macOS | Git, [Xcode Command Line Tools](https://v2.tauri.app/start/prerequisites/), [rustup](https://rustup.rs/), [Node.js 26](https://nodejs.org/en/download), [pnpm 10.33.3](https://pnpm.io/installation) |
| Recibir comentarios y ejecutar tareas | Inicia sesión en [Antigravity CLI](https://antigravity.google/docs/cli/headless/) o en la [aplicación de Codex](https://developers.openai.com/codex/app/) y en [Codex CLI](https://developers.openai.com/codex/cli/). Instala `hc` de [Herdr Core](https://herdr.dev/core/). |
| Usar Gemini como responsable o ejecutor | Inicia sesión en `agy` de [Antigravity CLI](https://antigravity.google/docs/cli/). |
| Conectarse en una ventana independiente | Google Chrome u otro navegador basado en Chromium |

Ejecuta la aplicación de Codex y Herdr con la misma cuenta de macOS. Los responsables y ejecutores de Codex requieren que el servicio local de Codex esté activo con una versión estable igual o superior a `0.179.0` e inferior a `1.0.0`. La aplicación de escritorio usa `~/.local/bin/hc` para iniciar el servidor.

```sh
git clone https://github.com/MinhoKang/AInteractive.git
cd AInteractive
pnpm install --frozen-lockfile
rustup toolchain install 1.100.1 --profile minimal
rustup target add --toolchain 1.100.1 wasm32-unknown-unknown
cargo +1.100.1 install --locked --root tools --version 0.2.130 wasm-bindgen-cli -j1
pnpm run build
```

### Aplicación de escritorio para macOS

```sh
pnpm desktop:mac
open target/debug/bundle/macos/AInteractive.app
```

Conserva el repositorio donde lo compilaste. La próxima vez, haz doble clic en [AInteractive.command](../../AInteractive.command).

### Navegador

Para usar el navegador, ejecuta `target/debug/ai-server` y abre el [panel](http://localhost:4310). Si la aplicación ya inició el servidor, abre directamente el enlace.

## Conectar tu proyecto

> **Publicar un comentario puede modificar archivos reales.** Los modelos externos que elijas pueden recibir comentarios, respuestas, información sobre los elementos seleccionados, código de la interfaz y cambios realizados. Conecta solo proyectos que puedas compartir con esos proveedores. Los agentes comprueban los archivos originales y su estado en Git antes de escribir. Tú decides cuándo hacer un commit, subir los cambios o desplegarlos.

1. Inicia el servidor de desarrollo como de costumbre. Ejecuta `pwd -P` en la raíz del proyecto para obtener la ruta absoluta.
2. Abre el hilo que recibirá las solicitudes. Para Gemini, busca el ID con `agy conversations list`. Para Codex en macOS, pulsa **⌘ + ⌥ + L** para [copiar el enlace del hilo](https://learn.chatgpt.com/docs/app/commands). Conserva solo el UUID que aparece después de `codex://threads/`.
3. En el inicio, introduce el nombre del proyecto, el origen del servidor de desarrollo (p. ej., `http://localhost:5173`) y la ruta absoluta del directorio que contiene `src/`. Elige Codex o Gemini e introduce el título y el UUID del hilo.
4. Pulsa **Registrar proyecto (프로젝트 등록)**. Si se solicita aprobación, introduce en cinco minutos el código de la sesión `rs-app` de Herdr o de la terminal del servidor y vuelve a enviar el formulario.
5. Abre el proyecto. Si no ves **Conectado (연결됨)**, pulsa **Conectar en Chrome (Chrome에서 연결)** o configura el [proxy o el complemento de Vite](guide.es.md#activar-la-selección-de-elementos).

## Del comentario a la revisión

Usa **Navegar (탐색)** para llegar a la pantalla y cambia a **Comentar (댓글)**. Puedes agrupar hasta 20 elementos de la misma ruta en un comentario.

Selecciona un botón y escribe «Desactiva Enviar hasta que elija un destinatario». Pulsa **Publicar comentario (댓글 등록)**.

Si aparece **Respuesta necesaria (답변 필요)**, responde en el hilo vinculado. Si aparece **Revisión solicitada (확인 요청)**, abre el marcador, revisa los archivos y las comprobaciones, prueba la interfaz y pulsa **Resolver (해결)**.

[Registrar el proyecto](guide.es.md#registrar-el-proyecto) · [Ajustes de ejecución](guide.es.md#ajustes-de-ejecución) · [Solución de problemas](guide.es.md#solución-de-problemas) · [Desarrollo y verificación](guide.es.md#desarrollo-y-verificación)
