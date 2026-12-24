# Guía de AInteractive

[← Volver al README](README.es.md)

[Probar el ejemplo](#probar-el-ejemplo) · [Conectar tu proyecto](#conectar-tu-proyecto) · [Del comentario a la revisión](#del-comentario-a-la-revisión) · [Ajustes de ejecución](#ajustes-de-ejecución) · [Solución de problemas](#solución-de-problemas) · [Desarrollo y verificación](#desarrollo-y-verificación) · [Cómo funciona](#cómo-funciona)

La aplicación se abre en inglés. Selecciona **Español** en **Settings → Language** desde el inicio o en **Project settings → App settings → Language** desde el espacio de trabajo. Los proyectos de ejemplo siguen en coreano.

## Antes de empezar

Cada persona compila AInteractive en su Mac y conecta sus cuentas de IA y repositorios locales. La aplicación de escritorio y el navegador comparten un servidor local. Los registros de proyectos, los comentarios y el historial de tareas se guardan por defecto en `~/.ainteractive`. Cada Mac tiene sus propios comentarios y su propia cola de tareas.

**Publicar un comentario puede modificar archivos reales.** Los modelos externos que elijas pueden recibir comentarios, respuestas, información sobre los elementos seleccionados, código de la interfaz y cambios realizados. Conecta solo proyectos que puedas compartir con esos proveedores. Los agentes comprueban los archivos originales y su estado en Git antes de escribir. Tú decides cuándo hacer un commit, subir los cambios o desplegarlos.

[Compilar y ejecutar](README.es.md#compilar-y-ejecutar)

Esto genera `ai-server`, `ai`, `ai-worker` y `ai-catalog` en `target/debug/`, además de los archivos WebAssembly del panel y del inspector de elementos en `public/pkg/`. Elige una de las dos formas de inicio.

### Aplicación de escritorio para macOS

En adelante también puedes hacer doble clic en [AInteractive.command](../../AInteractive.command). Si el servidor está detenido, la aplicación lo inicia en la sesión `rs-app` de Herdr. Al cerrar la ventana, el servidor sigue activo. La aplicación vuelve a conectarse al abrirla.

La aplicación está firmada para desarrollo local. **Conserva el repositorio donde lo compilaste.** La aplicación busca allí el ejecutable del servidor, los recursos web y las instrucciones de trabajo. Para usarla en otro Mac, compílala de nuevo en ese equipo.

Si solo hay un proyecto registrado, se abrirá directamente. Para añadir otro, pulsa el logotipo de AInteractive en la esquina superior izquierda y vuelve al inicio.

### Navegador

```sh
target/debug/ai-server
```

Deja la terminal abierta y visita el [panel de control](http://localhost:4310). Si la aplicación ya inició el servidor, abre directamente esa dirección. Una vez compilados, el servidor y el panel funcionan sin Node.js.

## Probar el ejemplo

Los dos ejemplos de React incluyen el complemento de Vite para seleccionar elementos. Abre otra terminal en la raíz del repositorio y ejecuta lo siguiente.

```sh
(cd fixtures/project-a && pwd -P)
pnpm fixtures
```

Pega la ruta que imprime el primer comando en **Ruta del repositorio local (로컬 저장소 경로)** para **모래 서재**. El segundo comando inicia ambos servidores de desarrollo.

| Proyecto | Servidor de desarrollo | Carpeta |
| --- | --- | --- |
| 모래 서재 | `http://127.0.0.1:4312` | [fixtures/project-a](../../fixtures/project-a) |
| 초록 정원 | `http://127.0.0.1:4313` | [fixtures/project-b](../../fixtures/project-b) |

1. Abre un hilo local en la aplicación de Codex para recibir solicitudes. Sigue los [pasos de registro](#registrar-el-proyecto) para **모래 서재**.
2. Abre **모래 서재** en AInteractive y comprueba que aparece **Conectado (연결됨)**. En modo **Navegar (탐색)**, pulsa **Acceso de prueba (데모 로그인)** y luego **Reenviar mensaje (메시지 전달)**.
3. Cambia a **Añadir tarea (작업 추가)** y selecciona **Enviar (보내기)**. Escribe «Desactiva Enviar cuando no haya salas de chat seleccionadas y actívalo cuando se seleccione al menos una». Pulsa **Añadir (추가)**.
4. Al terminar, compara el botón sin ninguna sala seleccionada y con una seleccionada. Revisa los archivos y las comprobaciones del comentario y pulsa **Completar tarea (작업 완료)**.

El ejemplo consume cuota de IA y modifica archivos en `fixtures/project-a/src/`. Para probar el flujo sin llamar a un modelo, usa las [comprobaciones automáticas](#comprobaciones-automáticas).

## Conectar tu proyecto

### Registrar el proyecto

1. Inicia el servidor de desarrollo como de costumbre. Ejecuta `pwd -P` en la raíz del proyecto para obtener la ruta absoluta.
2. Abre el hilo que recibirá las solicitudes. Para Gemini, busca el ID con `agy conversations list`. Para Codex en macOS, pulsa **⌘ + ⌥ + L** para [copiar el enlace del hilo](https://learn.chatgpt.com/docs/app/commands). Conserva solo el UUID que aparece después de `codex://threads/`.
3. En la pantalla de inicio de AInteractive, completa **Registrar proyecto (프로젝트 등록)** según la tabla. Puedes mantener los ajustes de ejecución predeterminados.
4. Pulsa **Registrar y abrir (등록 후 열기)**. Si se solicita un código de aprobación, introduce el código de un solo uso que muestra el servidor y vuelve a enviar el formulario. Caduca a los cinco minutos.

| Campo | Valor |
| --- | --- |
| Nombre del proyecto (프로젝트 이름) | Un nombre que reconozcas en la aplicación |
| Dirección del servidor de desarrollo (개발 서버 주소) | El origen sin ruta, por ejemplo `http://localhost:5173`. Usa `localhost` o `127.0.0.1` según la dirección real del servidor. |
| Ruta del repositorio local (로컬 저장소 경로) | Ruta absoluta del directorio que contiene la carpeta `src/` del proyecto |
| Agente orquestador (오케스트레이터 에이전트) | Codex o Gemini |
| Título del hilo (대화 제목) | Título del hilo que quieres vincular |
| ID del hilo (대화 ID) | UUID de 36 caracteres del hilo |

Busca el **código de aprobación** en la sesión `rs-app` de Herdr si la aplicación inició el servidor automáticamente. Si lo iniciaste a mano, consulta la terminal donde ejecutaste `ai-server`.

### Activar la selección de elementos

Abre el proyecto y busca **Conectado (연결됨)** sobre la vista previa. Si ves la página pero no puedes seleccionar elementos, elige una de estas opciones.

| Entorno | Cómo conectarse |
| --- | --- |
| Mantener el servidor tal como está | Pulsa **Conectar en Chrome (Chrome에서 연결)**. La ventana usa un perfil independiente y quizá tengas que volver a iniciar sesión. |
| Trabajar dentro de la aplicación | Cambia el servidor de desarrollo a otro puerto y ejecuta el proxy de AInteractive en la dirección registrada. |
| Gestionar tu propia configuración de Vite | Sigue la [configuración de ejemplo](../../fixtures/project-a/vite.config.mjs) para añadir el [complemento de desarrollo](../../packages/vite-plugin/index.mjs). Ajusta la ruta de importación a la ubicación del repositorio y reinicia Vite. |

Por ejemplo, si registraste `http://localhost:5173`, ejecuta el servidor de desarrollo en `127.0.0.1:5174`. En otra terminal, ejecuta este comando desde la raíz de AInteractive.

```sh
target/debug/ai-server proxy http://localhost:5173 5174
```

El proxy añade el inspector al HTML de la vista previa. Consulta la [guía de conexión](../../docs/install.md) para configurar los puertos y conocer las restricciones del navegador.

<details>
<summary>Inicio automático del entorno de desarrollo de NOWZ</summary>

Si `nowz-new` está en el mismo directorio padre que AInteractive y lo registras en `http://localhost:5173`, la aplicación inicia el servidor de desarrollo (5174) y el proxy (5173). Necesitas la versión de Node.js indicada en `.nvmrc`, Yarn y una sesión iniciada en Doppler. Consulta los registros en las sesiones `nowz-dev-5174` y `nowz-proxy-5173` de Herdr. Inicia manualmente los servidores de los demás proyectos.

</details>

## Del comentario a la revisión

Usa **Navegar (탐색)** para llegar a la pantalla y cambia a **Añadir tarea (작업 추가)**. Puedes agrupar hasta 20 elementos de la misma ruta en una tarea.

| Acción | Control |
| --- | --- |
| Seleccionar un elemento o área | Haz clic o arrastra |
| Añadir o quitar elementos | Mantén pulsada ⌘ o Ctrl y haz clic para alternar la selección, o arrastra con la tecla pulsada para añadir un área |
| Confirmar | Pulsa **Redactar tarea (작업 작성)** o Intro dentro de la vista previa |
| Cancelar | Pulsa Esc |

Pulsa **Añadir (추가)** para colocar un marcador en la selección.

1. El **orquestador** recibe la solicitud en el hilo de Codex o Gemini vinculado y la delega en un responsable. Las preguntas y el informe final llegan al mismo hilo.
2. El **responsable** revisa el código y los recursos disponibles y reparte los archivos para que los ejecutores no editen el mismo archivo.
3. Cada **ejecutor** comprueba los archivos originales y registra los cambios. El responsable revisa las diferencias y los resultados de las comprobaciones y pide correcciones si hace falta.
4. Si aparece **Respuesta necesaria (답변 필요)**, responde en el hilo vinculado. Si aparece **Revisión solicitada (검토 필요)**, abre el marcador, revisa los archivos y las comprobaciones, prueba la interfaz y pulsa **Completar tarea (작업 완료)**.

Los ejecutores buscan en `src/` de la raíz registrada los archivos de interfaz relacionados con la selección. Leen hasta 16 archivos y un total de 64.000 bytes por pasada. Interrumpen la escritura si hay cambios sin confirmar en un archivo antes de la primera edición o si el original cambia durante la tarea. Consulta los [archivos compatibles y los pasos de revisión y recuperación](../../docs/daemon.md).

## Ajustes de ejecución

Pulsa el icono de ajustes junto al proyecto en el inicio o abre **Ajustes del proyecto (프로젝트 설정)** en la barra de herramientas. En el cuadro de diálogo, pulsa **Guardar ajustes (설정 저장)** e introduce el código de aprobación del proyecto. La vista previa y el borrador del comentario se conservan.

| Ajuste | Valor predeterminado | Opciones |
| --- | --- | --- |
| Orquestador | Codex | Codex o Gemini, hilo, modelo y esfuerzo de razonamiento |
| Responsable | Codex | Codex o Gemini, modelo y esfuerzo de razonamiento |
| Ejecutores | Un ejecutor fijo de Codex | Candidatos de Codex y Gemini, orden, modelo y esfuerzo de razonamiento |
| Concurrencia por proyecto | 1 responsable y 1 ejecutor por responsable | De 1 a 8 de cada tipo |
| Concurrencia global | 2 responsables y 3 ejecutores | De 1 a 8 de cada tipo entre todos los proyectos de este Mac |

Comprueba la conexión en **Ajustes del modelo → Actualizar (모델 설정 → 새로고침)** antes de elegir el orquestador. Si cambias de agente, introduce el título y el ID del nuevo hilo. Elige por separado al responsable y a los ejecutores.

El modelo predeterminado de Gemini es **Gemini Neon High**. Si no figura en la lista del orquestador, se elige el primer modelo. El nombre del modelo incluye el esfuerzo de razonamiento. Hay tres formas de asignar ejecutores.

- **Fijo (고정)** usa un único ejecutor designado.
- **Prioridad (우선순위)** elige el primer ejecutor disponible de la lista.
- **Mayor cuota restante (잔여량 우선)** toma el menor porcentaje restante de los límites conocidos de cada candidato y elige el candidato con el valor más alto. En caso de empate, gana el que recupere su cuota antes. Si se desconocen todas las cuotas, se usa el orden de la lista.

En **Ajustes globales (전체 설정)**, despliega **Concurrencia global (전체 동시 실행 한도)**, cambia los valores y pulsa **Guardar límites globales (전체 한도 저장)**. Los ajustes de modelo se aplican a las tareas nuevas. Los límites se aplican al iniciar la siguiente tarea. Reducirlos no interrumpe las tareas en curso. Consulta los [ajustes y valores predeterminados](../../docs/registration.md).

### Cuando una tarea queda en cola

Antes de iniciar un responsable o ejecutor, el servidor comprueba los límites de concurrencia, el uso de CPU, la memoria disponible, la presión de memoria, el aumento del uso de memoria de intercambio y los conflictos de archivos. Una carga alta puede retrasar tareas aunque queden plazas para responsables. Consulta el motivo en el estado de ejecución. Cuando se liberan recursos o archivos, las tareas que cumplen los requisitos se inician automáticamente.

## Solución de problemas

| Síntoma | Qué comprobar |
| --- | --- |
| La aplicación no arranca | Comprueba que existen `~/.local/bin/hc` y `target/debug/ai-server` y que los puertos 4310 y 4311 están libres. |
| Faltan ajustes nuevos | Puede seguir activo el servidor anterior a la compilación. Espera a que terminen las tareas, reinicia el servidor con la nueva versión y pulsa **Recargar aplicación (앱 새로고침)** en la parte superior del proyecto. |
| No puedes comentar | Comprueba que el host y el puerto registrados coinciden con los del servidor y revisa los [métodos de conexión](../../docs/install.md). |
| El código no cambia | Comprueba que el servidor y la ruta del repositorio corresponden al mismo proyecto y que los archivos están guardados en un commit de Git. |
| Gemini está desconectado o se desconoce la cuota | Comprueba que `agy models` y `agy usage --json` responden y pulsa **Ajustes del modelo → Actualizar (모델 설정 → 새로고침)**. |
| Entrega incierta (전달 불명) | Consulta primero el hilo vinculado. Cancela y reintenta solo si la solicitud no llegó. Consulta los [pasos de recuperación](../../integrations/codex/README.md#보관과-복구). |

## Desarrollo y verificación

### Comprobaciones automáticas

Tras compilar, ejecuta estos comandos desde la raíz del repositorio. Las pruebas de navegador requieren Chromium de Playwright y las de compatibilidad con datos SQLite anteriores requieren Python 3. Las pruebas inician sus propios servidores de ejemplo.

```sh
pnpm exec playwright install chromium
pnpm run check
pnpm test
pnpm run qa
```

`pnpm run qa` comprueba los [ajustes y comentarios en el navegador](../../tests/rust-e2e.mjs) y conecta el [servidor, la CLI y el ejecutor reales en un repositorio Git temporal](../../tests/rust-workflow.mjs). Utiliza dobles de prueba para los modelos de IA y Herdr. También verifica la [vista previa](../../tests/rust-preview.mjs), los [estilos](../../tests/rust-style.mjs) y la [compatibilidad con datos SQLite anteriores](../../tests/compat/check_v1.py).

### Entorno local

| Variable | Valor predeterminado | Uso |
| --- | --- | --- |
| `AINTERACTIVE_HOME` | `~/.ainteractive` | Proyectos, comentarios e historial de tareas |
| `AINTERACTIVE_WEB_PORT` | `4310` | Panel del navegador |
| `AINTERACTIVE_PORT` | `4311` | API local |
| `AINTERACTIVE_CHROME` | Google Chrome en macOS | Ruta del ejecutable del navegador para la ventana independiente |

La aplicación de escritorio usa los puertos 4310 y 4311. Si cambias el puerto del panel en el navegador, ajusta también `parentOrigin` en el complemento de desarrollo para que coincida con el origen del panel.

## Cómo funciona

[← Volver al README](README.es.md)

El diagrama muestra varios ejecutores trabajando en paralelo. El número real depende del alcance de la tarea y de los límites de concurrencia.

```mermaid
flowchart TD
    A["👤 Usuario"] --> B["AInteractive<br/>Vista de desarrollo en vivo"]
    B --> C["Seleccionar elementos y comentar"]
    C --> D["Contexto de la página y los componentes<br/>+ solicitud del usuario"]

    D --> E["🧠 Orquestador<br/>Codex o Gemini"]
    E --> F["Recibir la solicitud y delegar al servidor"]
    F --> G["Planificador de AInteractive"]

    G --> H["Leer los ajustes de modelo del proyecto"]
    H --> I["Comprobar uso de IA y recursos del sistema"]
    I --> J{"¿Se puede ejecutar?"}

    J -->|Recursos insuficientes o límite alcanzado| K["Cola de tareas"]
    K --> I

    J -->|Sí| L["Herdr<br/>Iniciar sesión independiente del responsable"]

    L --> M["📋 Responsable de planificación<br/>Analizar la solicitud y planificar"]
    M --> N["Repartir tareas y detectar conflictos de archivos"]

    N --> O{"Asignación de ejecutores"}
    O -->|Fijo| P["Usar el modelo designado"]
    O -->|Prioridad| Q["Elegir el primer modelo disponible"]
    O -->|Mayor cuota restante| R["Elegir según la cuota disponible"]

    P --> S["Herdr<br/>Iniciar sesiones independientes de ejecución"]
    Q --> S
    R --> S

    subgraph Workers["⚙️ Tareas paralelas en segundo plano"]
        direction LR
        T["Ejecutor Codex<br/>Editar y comprobar el código"]
        U["Ejecutor Gemini<br/>Editar y comprobar el código"]
        V["Ejecutor adicional<br/>Editar y comprobar el código"]
    end

    S --> T
    S --> U
    S --> V

    T --> W["Recopilar cambios y resultados"]
    U --> W
    V --> W

    W --> X["🔍 Responsable de revisión independiente<br/>Revisar el código y verificar los cambios"]

    X -->|Requiere correcciones| N
    X -->|Requiere decisión del usuario| Y["🧠 Orquestador<br/>Preguntar en el hilo vinculado"]
    M -->|Requiere aclaración| Y

    Y --> Z["👤 Respuesta del usuario"]
    Z --> M

    X -->|Comprobaciones superadas| AA["🧠 Orquestador<br/>Comunicar los resultados"]

    AA --> AB["AInteractive<br/>Mostrar resultados y cambios"]
    AB --> AC["👤 Verificación final del usuario"]

    AC -->|Más comentarios| C
    AC -->|Resolver| AD["✅ Tarea completada"]

    classDef user fill:#17365D,stroke:#60A5FA,color:#DBEAFE
    classDef orchestrator fill:#3B2463,stroke:#A78BFA,color:#EDE9FE
    classDef lead fill:#10483C,stroke:#34D399,color:#D1FAE5
    classDef worker fill:#153B50,stroke:#38BDF8,color:#E0F2FE
    classDef scheduler fill:#493517,stroke:#FBBF24,color:#FEF3C7
    classDef complete fill:#14532D,stroke:#4ADE80,color:#DCFCE7

    class A,B,C,Z,AB,AC user
    class E,F,Y,AA orchestrator
    class L,M,N,X lead
    class S,T,U,V,W worker
    class G,H,I,J,K,O,P,Q,R scheduler
    class AD complete
```

[Instalación y conexión](../../docs/install.md) · [Registro de proyectos](../../docs/registration.md) · [Responsables y ejecutores](../../docs/daemon.md) · [Integración con Codex](../../integrations/codex/README.md) · [Instrucciones del orquestador](../../integrations/codex/SKILL.md) · [Registro de verificación](../../docs/implementation-plan.md)
