# Auditoría 08: seguridad y configuración (solo lectura)

Rutas relativas a `/home/nick/Escritorio/Proyectos/Annotix`. Orden: de más a menos grave.

## ALTA

### 1. Proyecto cifrado: audio, vídeo, CSV, fotogramas de vídeo y `mcp.json` se escriben en claro
- Gravedad: alta. Certeza: confirmado.
- `src-tauri/src/store/audio.rs:139` (copia del audio) y `:415` (audio TTS), `src-tauri/src/commands/video_commands.rs:87` (copia del vídeo) y `:560` (miniaturas de fotogramas con `thumb.save`), `src-tauri/src/store/tabular.rs:46` (CSV), `src-tauri/src/mcp/meta.rs:228,237` (`mcp.json`).
- Estos caminos usan `fs::copy`, `fs::write` o `save` directos y no pasan por `io::escribir_ruta`, `cifrar_para_ruta` ni `guardar_imagen`. Con el cifrado activo, todo lo que se añada después por estas vías queda legible en disco. Es contenido de paciente (vídeo clínico, audio de voz, tablas, fotogramas) y `docs/cifrado-en-reposo.md` promete que "los archivos del proyecto en disco no se leen sin la frase". La conversión inicial sí cifra lo que ya existía, así que el proyecto queda mezclado sin aviso.
- `mcp.json` guarda nombres de lectores, la asignación por imagen y el sha256 de cada original. Se lee con `read_to_string`, así que si la conversión lo cifra, el MCP deja de poder leerlo ("ilegible").
- Arreglo: pasar todas las escrituras de archivos de proyecto por `store::io` (`escribir_ruta` o `cifrar_para_ruta`) y las lecturas por `leer_ruta`. Añadir un test que recorra el árbol de un proyecto cifrado y falle si algún archivo (salvo `vault.json` y `training/`) no empieza por `ANXENC01`.

### 2. Un fallo de descifrado en `audit.jsonl` cifrado trunca el registro (`set_len`) y no lo declara
- Gravedad: alta. Certeza: confirmado.
- `src-tauri/src/audit/log.rs:92-109` (`abrir`), `src-tauri/src/audit/cifrado.rs:157-175`, `log.rs:165`.
- `cifrado::leer` corta en la primera línea que no descifra, y `abrir` hace `set_len(bytes_validos)`, así que se borran físicamente todas las líneas siguientes. Pasa con una línea manipulada, con un solo bit dañado, o con una clave equivocada: con la clave mala falla la primera línea y el registro entero queda reducido a la cabecera (ver hallazgo 3).
- Además el evento `log.opened` usa `cont.cola_truncada` (calculado sobre el texto en claro, vacío en este caso) y no la variable `cola_truncada` local. Resultado: `discarded_partial_line` sale `false` aunque se haya destruido el historial. El borrado es irreversible y no deja rastro.
- Arreglo: no truncar nunca si el fallo no es una única última línea sin `\n`. En ese caso devolver error y no escribir. Marcar `discarded_partial_line` con el valor real y, mejor, mover la cola descartada a `audit.jsonl.discarded` en lugar de borrarla.

## MEDIA

### 3. `abrir_proyecto_recordado` no valida la clave del llavero contra el proyecto
- Gravedad: media. Certeza: confirmado.
- `src-tauri/src/commands/crypto_commands.rs:171-177`.
- La "comprobación" cifra y descifra `b"x"` con la propia clave recordada, así que siempre pasa. El `vault` solo se usa para `slots.iter().any(|_| true)`. Si la entrada del llavero (que va por `project_id`) no corresponde a la clave actual, por ejemplo tras restaurar una copia con otro `vault.json` o reimportar con otra clave, el proyecto se marca desbloqueado con una clave falsa. Las lecturas fallan, y la primera escritura de auditoría puede destruir el registro (hallazgo 2).
- Arreglo: validar descifrando de verdad `project.json` (como hace `importar_clave_proyecto`) o un bloque canario guardado en el vault. Si falla, `llavero::olvidar` y devolver `false`.

### 4. Degradación a texto plano aceptada en proyecto cifrado (sin autenticar la ausencia de cifrado)
- Gravedad: media. Certeza: confirmado.
- `src-tauri/src/store/io.rs:25-30, 53-57`; `audit/cifrado.rs:126`.
- Si el archivo no empieza por `ANXENC01`, se devuelve tal cual aunque haya `vault.json` y el proyecto esté desbloqueado. Quien pueda escribir en la carpeta (sincronización en la nube, disco compartido, P2P mal depurado) puede sustituir `project.json` o una imagen por una versión en claro y la app la acepta. Se rompe la promesa de que un archivo movido o cambiado "deja de descifrar". Tampoco se detecta que el `audit.jsonl` cifrado se reemplace por uno en claro con cadena recalculada.
- Arreglo: con `hay_vault && clave presente`, rechazar los archivos sin cabecera, salvo una lista explícita de rutas pendientes de conversión (modo "conversión en curso" guardado en el vault).

### 5. Tauri: `csp: null`, ámbito de `fs`/asset en todo `$HOME`, y plugin `fs` con remove/rename/write
- Gravedad: media. Certeza: confirmado (configuración); la explotación exige ejecución de JS en el webview.
- `src-tauri/tauri.conf.json:23-39`, `src-tauri/capabilities/default.json:20-46`.
- No hay CSP. El ámbito de `fs` y de `assetProtocol` incluye `$HOME/**`, `$TEMP/**` y `/tmp/**`, con `fs:allow-write*`, `allow-remove` y `allow-rename`. Cualquier inyección de script (la app muestra texto de LLMs, nombres de proyecto y de paciente, y respuestas de proveedores) podría leer y borrar `~/.ssh`, `~/.config` o `config.json` con las claves de nube. No encontré `dangerouslySetInnerHTML` ni `innerHTML`, lo que baja la probabilidad pero no el impacto.
- Arreglo: definir una CSP (`default-src 'self'; img-src 'self' asset: blob: data:; connect-src ipc: http://ipc.localhost`). Reducir el ámbito de `fs` y asset a la carpeta de proyectos y a `$APPDATA`. Quitar `allow-remove` y `allow-rename` si el front no los usa.

### 6. Comandos `read_text_file`, `read_binary_file` y `write_binary_file`: lectura y escritura arbitrarias, sin uso en el front
- Gravedad: media. Certeza: confirmado.
- `src-tauri/src/commands/fs_commands.rs:5-22`, registrados en `src-tauri/src/lib.rs:361-363`.
- No hay ninguna referencia en `src/` (grep). Aceptan cualquier ruta sin comprobar el ámbito del plugin `fs`, así que saltan hasta el límite de `$HOME/**` del hallazgo 5. `read_binary_file` también lee `vault.json`, la config con las claves, etc.
- Arreglo: eliminarlos del `invoke_handler`.

### 7. Claves de proveedores de nube y de LLM en `config.json` en claro, y `get_config` las entrega completas al front
- Gravedad: media. Certeza: confirmado.
- `src-tauri/src/store/config.rs:5-45,121-130,218`; `src-tauri/src/commands/config_commands.rs:85-89`.
- Kaggle `apiKey`, Lightning, Hugging Face `token`, Saturn `apiToken` y `llm.api_key` van en `~/.local/share/annotix/config.json` con permisos por defecto (normalmente 0644), escritura no atómica y sin llavero, aunque `keyring` ya es dependencia. `get_config` devuelve todo a JS, y esas claves viven en memoria del webview.
- Además, `AppConfig::load` hace `serde_json::from_str(..).unwrap_or_default()`: un `config.json` corrupto o truncado se carga como vacío y el siguiente `save` borra `projects_dir` y todas las credenciales.
- Arreglo: guardar los secretos en el llavero (`keyring`) y dejar solo marcadores en el JSON. Escribir con `.tmp`, rename y modo 0600. Si el parseo falla, conservar copia `.bak` y no sobrescribir. Hacer que `get_config` devuelva los secretos enmascarados.

### 8. `update_packages`: argumentos arbitrarios a `pip install`
- Gravedad: media. Certeza: confirmado.
- `src-tauri/src/commands/settings_commands.rs:159-191`, `src-tauri/src/training/python_env.rs:347-349`.
- `packages: Vec<String>` llega del front y se pasa tal cual: `pip install <pkg>`. Un valor como `--index-url=http://…`, `-r archivo`, `git+https://…` o una URL ejecuta código arbitrario del atacante (`setup.py`) con los permisos del usuario.
- Arreglo: validar contra una lista blanca de nombres, o al menos exigir regex `^[A-Za-z0-9._-]+([=<>!~]=?[A-Za-z0-9.*+!_-]+)?$` y pasar `--` antes del paquete.

### 9. MCP: `confirm=true` lo pone el propio agente, y no hay ninguna autenticación ni permiso P2P
- Gravedad: media. Certeza: confirmado.
- `src-tauri/src/mcp/ops/mod.rs:100-109`, `mcp/ops/project.rs:179-195`, `mcp/ops/import.rs:168-188`, `mcp/server.rs`.
- `project_delete`, `images_delete` y `session_close` "exigen confirmación", pero la confirmación es un booleano del mismo JSON de la llamada. Un agente (o un prompt inyectado en un documento que lea) puede borrar un proyecto entero en una sola llamada. El MCP es otro proceso sin `P2pState`, por lo que ignora `check_permission` (roles, `can_delete`, `Manage` de `delete_project`) y los bloqueos `locked_by` de imágenes. El documento afirma que "quien puede lanzar el proceso ya tiene los permisos del usuario", pero no menciona los permisos P2P.
- Arreglo: pasar las destructivas por una confirmación fuera de banda, por ejemplo un token de un solo uso que el humano copia desde la app o una lista de permisos en `mcp.json`. Rechazar operaciones de escritura si `pf.p2p` tiene sesión y el rol no es líder.

### 10. MCP `export`: ruta de salida arbitraria y nombre de proyecto sin sanear en la ruta por defecto
- Gravedad: media. Certeza: confirmado.
- `src-tauri/src/mcp/ops/export.rs:245-253`.
- `output` se usa con `File::create` sin restricción: sobrescribe cualquier archivo escribible del usuario (`~/.bashrc`, `config.json`) con un zip y deja ahí las imágenes del proyecto, también si el proyecto está cifrado. En la ruta por defecto, `pf.name` (que el agente fija con `project_create`) se concatena en `dir.join("exports").join(format!("{}_…zip", name))` sin sanear: un nombre `../../x` sale de `exports/`. Además, el export por defecto cae dentro del proyecto y la conversión a cifrado lo cifrará después.
- Arreglo: limitar `output` a una carpeta de exportación configurada o exigir que no exista. Aplicar `safe_path::sanitize_filename` al nombre. Rechazar rutas que no sean hijas del directorio permitido.

### 11. MCP `import_images`: `manifest_csv` admite cualquier archivo y deja symlinks huérfanos
- Gravedad: media. Certeza: confirmado.
- `src-tauri/src/mcp/ops/import.rs:38-56,129-139`.
- `rutas_de_dir` filtra por extensión de imagen, pero `rutas_de_csv` no. En modo `symlink` el enlace se crea (`:136`) antes de comprobar `image_dimensions` (`:139`). Si el archivo no es imagen (`~/.ssh/id_ed25519`, `/etc/shadow`), la llamada falla pero el symlink queda en `images/`. Más tarde lo sirven el servidor web (`leer_ruta`), los exports y el zip del proyecto. El sha256 de cualquier archivo legible también se calcula y se guarda en `mcp.json`.
- Arreglo: filtrar por extensión y por cabecera de imagen en ambos caminos, comprobar dimensiones antes de enlazar y borrar el enlace si falla. Exigir que los destinos de symlink estén bajo una raíz permitida.

### 12. Servidor web `serve`: escucha en `0.0.0.0` por HTTP plano, con token en la URL, y sirve imágenes descifradas
- Gravedad: media. Certeza: confirmado (diseño), con una sospecha de traversal.
- `src-tauri/src/serve/server.rs:42-45,177`, `serve/routes.rs:98-126,296-376`.
- Todo el tráfico, incluidas imágenes ya descifradas de proyectos cifrados, anotaciones y el token (`?token=` en la URL, que acaba en historial, logs de proxy y cabecera Referer), viaja en claro por la red local. El token se compara con `ct_eq`, lo que está bien. `leer_ruta` descifra para cualquiera que tenga el token.
- Sospecha: `get_image_thumbnail` hace `join("thumbnails").join(format!("{}.jpg", image_id))` con `image_id` de la URL. Con `%2F` en el segmento (axum decodifica `Path`), podría salir de `thumbnails/` y leer cualquier `*.jpg` que el usuario pueda leer, con token válido.
- Arreglo: aceptar el token solo por cabecera `Authorization`. Validar `image_id` como UUID o con `sanitize_filename`. Avisar en la UI de que es HTTP en claro y ofrecer bind a `127.0.0.1` o TLS. Pedir confirmación antes de servir un proyecto cifrado.

### 13. Conversión a/desde cifrado sin exclusión mutua frente a escrituras de la app
- Gravedad: media. Certeza: sospecha (flujo leído, sin reproducir).
- `src-tauri/src/commands/crypto_commands.rs:98-102,121-123`, `src-tauri/src/crypto/conversion.rs:156-174`.
- `activar_cifrado` y `desactivar_cifrado` corren síncronos mientras la app sigue aceptando guardados. `convertir_uno` lee el archivo, lo transforma y luego renombra sobre el original. Un guardado concurrente de `project.json` o de una imagen entre la lectura y el rename se pierde. Los errores por archivo no abortan el comando: devuelve `Ok(avance)` con `fallos` y el proyecto queda mezclado (la reanudación es posible, pero la UI debe mostrar los fallos y bloquear la edición).
- Arreglo: tomar un bloqueo por proyecto (el mismo de `with_project_mut`) durante la conversión y rechazar escrituras con "conversión en curso". Hacer que `fallos` no vacío sea un error visible.

## BAJA

### 14. Restos en claro tras cifrar: bloques liberados, `.tmp` y recorrido que sigue enlaces
- Gravedad: baja. Certeza: confirmado.
- `src-tauri/src/crypto/conversion.rs:57-63,82-91`.
- El original se sobrescribe por rename, no se sobrescribe ni se hace `fsync`, así que el texto plano sigue recuperable en bloques libres, sobre todo en SSD y sistemas con journaling. Los `*.tmp` se excluyen del recorrido: uno que haya dejado una escritura interrumpida, en claro, queda sin cifrar. `ruta.is_dir()` sigue symlinks, así que una carpeta enlazada dentro del proyecto haría que se cifren archivos fuera de él. El documento no dice que no se borra de forma segura.
- Arreglo: avisar en la UI, cifrar o borrar los `.tmp` huérfanos, usar `symlink_metadata` en el recorrido.

### 15. Operaciones sensibles sin registro de auditoría, y `quitar_frase_cifrado` sin comprobar la frase
- Gravedad: baja. Certeza: confirmado.
- `src-tauri/src/commands/crypto_commands.rs:110-133,203-248`.
- Solo `project_key.exported` queda en el registro. No quedan activar o desactivar cifrado, cambiar, añadir o quitar frase, importar clave compartida, abrir o cerrar el proyecto. El documento ya lo declara pendiente para accesos, pero cambios de ranuras y quitar cifrado son cambios, no accesos. `quitar_frase_cifrado` y `cambiar_frase_cifrado` no exigen proyecto abierto ni la frase del que quita: cualquiera con acceso a la UI puede quitar la frase de otro colaborador. Cuando el proyecto se borra desde la app (`delete_project`) tampoco queda constancia, a diferencia de lo que hace el MCP.
- Arreglo: añadir eventos (`encryption.enabled/disabled`, `slot.added/removed/changed`) a la taxonomía y exigir la frase de una ranura distinta para quitar otra.

### 16. Atribución errónea en el registro de auditoría del MCP y garantía de "cola truncada" sobrevendida
- Gravedad: baja. Certeza: confirmado.
- `src-tauri/src/mcp/ops/mod.rs:28-31,56-85`; `docs/audit-log.md`, `docs/cifrado-en-reposo.md:85-87`.
- `call` ejecuta `dispatch` (que escribe `data.imported`, `data.exported`, `classes.changed` con `state.audit`) antes de `registrar`, que es quien hace `set_actor(agent:mcp)`. En la primera llamada de cada proyecto en el proceso, los eventos de dominio salen con `actor = local`, o sea atribuidos a la persona. Además, el documento dice que el cifrado línea a línea impide que "borrar el final del registro pase inadvertido", pero borrar líneas completas del final deja un registro válido (el contador de nonce y la cadena siguen siendo coherentes). Solo se detecta si queda una línea rota.
- Arreglo: llamar a `set_actor` antes de `dispatch`. Corregir el texto del documento o anclar el último `seq` y `hash` en otro sitio (por ejemplo `data_dir`).

### 17. Automatización de navegador: `provider` sin sanear en rutas TOML, selectores interpolados en JS, y `test_launch_browser` ejecuta cualquier ruta
- Gravedad: baja. Certeza: confirmado.
- `src-tauri/src/commands/automation_commands.rs:82-90,146-164`; `browser_automation/llm_chat.rs:205-228,238-246,309-328`; `colab_free.rs:573-600`.
- `get_provider_selectors` y `save_provider_selectors` hacen `dir.join(format!("{}.toml", provider))` con `provider` del front: permite leer y escribir cualquier `*.toml` (con `../`) y, en el segundo caso, solo si parsea como `ProviderConfig`. Los valores `css` y `fallback` del TOML se insertan en `document.querySelector('…')` escapando solo `'`, no `\`, así que un selector malicioso puede romper la cadena e inyectar JS en la página del proveedor, donde está la sesión Google o del LLM del usuario. `test_launch_browser(path)` y `preferred_browser_path` lanzan cualquier ejecutable. El perfil persistente del navegador (cookies) vive sin cifrar en `data_dir/browser_automation`.
- Arreglo: aceptar `provider` solo de la lista fija. Escapar selectores con `serde_json::to_string`. Validar que `path` de navegador esté entre los detectados.

### 18. Descargas ejecutables o de modelos sin comprobar integridad
- Gravedad: baja. Certeza: confirmado.
- `src-tauri/src/training/micromamba.rs:81-135`, `src-tauri/src/inference/sam/download.rs:44-115`.
- Se baja `https://micro.mamba.pm/.../latest`, se extrae con `tar` y se ejecuta, sin sha256 ni firma, sin comprobar el código HTTP y sin fijar versión. Los modelos SAM descargados tampoco se verifican. La protección es solo TLS (rustls, sin desactivación de certificados; no encontré `danger_accept_invalid_*`).
- Arreglo: fijar versión y sha256 esperado en el código y verificar antes de extraer o cargar.

### 19. Frase de paso: mínimo de 8, sin normalización Unicode y sin borrado de memoria
- Gravedad: baja. Certeza: confirmado.
- `src-tauri/src/commands/crypto_commands.rs:86,209,227,284`; `src-tauri/src/crypto/vault.rs:500-513`.
- Solo se exige longitud 8 tras `trim`, pero la derivación usa los bytes tal cual (con espacios y sin NFC/NFKC), así que la misma frase escrita en teclados o sistemas con otra composición Unicode puede no abrir el proyecto. Las frases (`String` en comandos) y la clave exportada (`exportar_compartida`) no se zeroizan y viajan al webview. Argon2id 64 MiB, t=3, p=1 está en la recomendación mínima de OWASP.
- Arreglo: normalizar a NFC antes de derivar (con migración, probando ambas formas al abrir), exigir 12 o más o medidor de entropía, y usar `Zeroizing<String>`.

### 20. `vault.json`: parámetros del KDF sin tope al abrir, `p` fuera del AAD, sin `fsync`
- Gravedad: baja. Certeza: confirmado.
- `src-tauri/src/crypto/vault.rs:500-523, 541-548`.
- Un `vault.json` con `m` enorme provoca asignación de memoria sin límite al abrir (denegación de servicio). `aad()` incluye `m` y `t`, no `p`. `escribir` hace `write` y `rename` sin `fsync` del archivo ni del directorio, y el documento justifica el `.tmp` por los cortes de luz: un corte en mala hora puede dejar `vault.json` vacío y perder el proyecto.
- Arreglo: acotar `m`, `t` y `p` a rangos razonables al leer, incluir `p` en el AAD en una versión nueva, hacer `sync_all()` antes del rename y mantener `vault.json.bak`.

### 21. Modo estudio: `study_log_verify` lee cualquier ruta y el filtro de anonimato solo rechaza `/`, `\` y textos largos
- Gravedad: baja. Certeza: confirmado.
- `src-tauri/src/commands/study_commands.rs:104-107,98-100`; `src-tauri/src/study/log.rs:123-145`.
- `study_log_verify(path)` abre cualquier archivo (el mensaje de error nombra la ruta). `study_log_emit` acepta desde el front cualquier cadena corta sin `/` ni `\`, como "Juan Pérez" o un número de ficha, y la escribe en el registro "anónimo por diseño" que luego se exporta.
- Arreglo: restringir `verify` a `logs_dir()` y validar los campos de `payload` por evento con una lista de claves y tipos.

### 22. `project_dir(project_id)` no valida el identificador
- Gravedad: baja. Certeza: confirmado.
- `src-tauri/src/store/state.rs:72-75`.
- `projects_dir.join(project_id)` con un id absoluto o con `..` sale de la carpeta de proyectos, y de ahí se llega a `remove_dir_all` (`projects.rs:558-572`), a `vault.escribir` y a las conversiones. Solo es explotable desde un front comprometido, pero la comprobación es trivial. La importación `.tix` usa `enclosed_name` y P2P usa `sanitize_filename`, que están bien.
- Arreglo: exigir que el id sea un UUID v4 en `project_dir`.

### 23. Clave de API de LLM enviada a `base_url` sin exigir HTTPS
- Gravedad: baja. Certeza: sospecha (no revisé la validación de `base_url` en el front).
- `src-tauri/src/store/config.rs:121-130`; `src-tauri/src/commands/tts_commands.rs:89-152`.
- Con proveedor `openai-compatible`, la URL base la fija el usuario y la clave va en `Authorization` o `x-api-key`. Si la URL es `http://`, viaja en claro.
- Arreglo: exigir `https://` salvo `localhost` o `127.0.0.1`.

## Dependencias y configuración Tauri

- No encontré funciones peligrosas activadas ni versiones claramente obsoletas en `Cargo.toml`. `reqwest` usa `rustls-tls` y no hay verificación TLS desactivada. `zip` va sin `default-features`.
- `headless_chrome` con la característica `fetch` incluye código de descarga de Chromium que no se usa (se pasa `path`). Conviene quitarla.
- `capabilities/default.json` aplica solo a la ventana `main`, lo cual es correcto. No hay claves `dangerous*`. Lo preocupante está en los hallazgos 5 y 6.

## Partes del área que NO llegué a revisar

- `src/features/settings/`: solo revisé `CloudProvidersSection.tsx` y `GeneralSection.tsx` por muestreo y no leí el resto (unas 4.200 líneas).
- `src/features/browser-automation/`: no lo leí.
- `src/features/setup/`: solo `SetupScreen.tsx` (una llamada a `set_projects_dir`).
- `src/features/projects/components/EncryptionPanel.tsx`: solo el tipo de los campos, sin revisar el flujo completo.
- `src-tauri/src/browser_automation/step_engine.rs`, `mod.rs` y la mayor parte de `colab_free.rs` (subida del dataset a Colab con datos de paciente; no verifiqué si avisa).
- `src-tauri/src/study/hardware.rs`, `verify.rs` y la lógica de `close_orphan_sessions`.
- `src-tauri/src/commands/` salvo `crypto`, `automation`, `config`, `fs`, `study` y trozos de `settings`/`project`: no revisé `p2p_commands`, `export_commands`, `training_commands` (credenciales de nube en uso real, mensajes de error con secretos) ni `serve_commands`.
- Los tests de `crypto/`, `mcp/` y `net/` (`tests.rs`) no los leí.
- `src-tauri/src/mcp/ops/session.rs` y `import::annotations` (parte de pre-etiquetas): no los revisé línea a línea.
- El flujo de `upload_images_with_progress` en un proyecto cifrado y los caminos de exportación (ZIP, `.tix`), donde la salida en claro es intencionada.
