# Auditoría 02 — almacenamiento y comandos (store/, commands/, audit/, lib.rs, src/lib)

Rutas relativas a `src-tauri/src/` salvo que se indique. 22 hallazgos, de más a menos grave.

---

## 1. Añadir una clase tras borrar otra en el mismo diálogo fusiona las anotaciones de la borrada en la nueva
- Gravedad: alta. Certeza: confirmado.
- `store/projects.rs:421-445` (id_map) y `src/features/projects/components/ClassManager.tsx:48`.
- El front asigna el id de una clase nueva como `max(ids)+1`. Con clases [0:A, 1:B, 2:C], si el usuario borra C y añade D antes de guardar, D recibe id 2. `save_classes` construye `id_map` con "toda clase cuyo id ya existía en disco", así que D se toma por C: todas las anotaciones, tracks y eventos de audio de C pasan a D en silencio. No hay forma de deshacerlo (el reetiquetado se persiste de inmediato y se audita sólo como cambio de nombres).
- Arreglo: que el front marque las clases nuevas (sin id o con id temporal negativo) y que Rust sólo remapee ids presentes en disco con el mismo `name` previo o con una bandera explícita, rechazando ids duplicados en la entrada.

## 2. Los hilos de entrenamiento en nube leen y escriben `project.json` por fuera de la caché
- Gravedad: alta. Certeza: confirmado.
- `training/cloud/mod.rs:362-371, 524-555` (`update_job_status`, `update_job_progress`, `update_job_model` y el volcado de métricas) frente a `store/state.rs:162` y `store/projects.rs:590`.
- Esos hilos hacen `io::read_project` + `io::write_project` directo sobre disco sin pasar por `with_project_mut`. La caché de `AppState` queda con el `training_jobs` viejo y con `dirty=false`; la siguiente escritura de cualquier comando (guardar una anotación, por ejemplo) serializa la caché y pisa el estado, el progreso y el `best_model_path` del trabajo: el entrenamiento terminado vuelve a verse "running" o sin modelo. A la inversa, una escritura del hilo entre el `read` y el `write` pisa cambios de anotaciones hechos por la UI en ese intervalo (actualización perdida de imágenes enteras, no sólo del job).
- Arreglo: usar `AppState::with_project_mut` desde esos hilos (pasar el `AppHandle`/`Arc<AppState>`), o al menos `evict_from_cache` tras cada escritura y bloqueo por proyecto.

## 3. `convert_project_images` borra el archivo original antes de que `project.json` apunte al nuevo
- Gravedad: alta. Certeza: confirmado.
- `store/images.rs:1036` (borrado) y `store/images.rs:1060-1070` (actualización de `project.json` al final).
- Cada imagen se convierte en paralelo y su original se elimina de inmediato, pero los nuevos nombres de archivo sólo se escriben en `project.json` cuando termina todo el lote. Un cierre de la app, un fallo de disco o un error en `with_project_mut` a mitad de un proyecto de miles de imágenes deja un número arbitrario de entradas apuntando a archivos que ya no existen (el `.jpg` borrado) y los `.webp` huérfanos. Además el comando es síncrono (ver hallazgo 14).
- Arreglo: escribir todos los destinos, actualizar `project.json` y sólo entonces borrar los originales; o conservar el original hasta el commit final.

## 4. `cleanup_orphan_frames` borra fotogramas y miniaturas de extracciones que están en curso
- Gravedad: alta. Certeza: confirmado.
- `commands/video_commands.rs:185` (se llama antes de `begin_extraction` en la línea 187) y `:265-318`.
- La limpieza se ejecuta antes de comprobar si ya hay una extracción en marcha para ese vídeo, y borra del directorio de imágenes cualquier archivo `*_{video_id}_frame_*` que no esté en `project.json`, y de `thumbnails/` cualquier miniatura cuyo id no esté en `project.json`. Una extracción activa escribe los fotogramas a disco y sólo los registra cada `BATCH_FLUSH_SIZE` fotogramas, así que: (a) pulsar "extraer" dos veces, o el resume del arranque coincidiendo con el usuario, borra los fotogramas pendientes del hilo vivo, que luego commitea entradas cuyo archivo no existe; (b) lanzar la extracción de un segundo vídeo borra las miniaturas de los fotogramas pendientes del primero (la limpieza de miniaturas no filtra por vídeo).
- Arreglo: llamar a `begin_extraction` primero y ejecutar la limpieza sólo si se obtuvo la reserva; restringir el barrido de miniaturas a los ids de fotogramas de ese vídeo.

## 5. Recorrido de rutas en escrituras con nombres venidos del front (`save_tts_recording`, `create_tabular_data`)
- Gravedad: alta. Certeza: confirmado.
- `store/audio.rs:413` (`sentence_id` y `file_ext` van sin sanear a `audio_dir.join(format!("{}_{}.{}", ...))`) y `store/tabular.rs:83` (`name.replace(" ", "_")` sin quitar `/`, `..`, `\`) seguido de `csv::Writer::from_path` en `:86`.
- `sentence_id`/`file_ext` con `../../` escriben bytes arbitrarios (base64 decodificado) fuera de `audio/`; un `name` con `../` crea o trunca un `.csv` en cualquier ruta escribible. Quien controla el argumento es el webview (XSS en una anotación mostrada, texto TTS importado, etc.), no un usuario con acceso de todos modos. Contraste: `import_tabular_data` (`tabular.rs:43`) sí usa `sanitize_filename`.
- Arreglo: pasar ambos por `safe_path::sanitize_filename` (y validar `file_ext` contra una lista) y usar `safe_join`.

## 6. `project_dir()` concatena el id sin validarlo: `delete_project` con un id manipulado borra fuera de la carpeta de proyectos
- Gravedad: alta. Certeza: confirmado (falta de validación); la explotación exige controlar el argumento desde el webview.
- `store/state.rs:72-75`, usado por `store/projects.rs:558-572` (`remove_dir_all`), `commands/project_commands.rs` (`zip_project`, `reveal_project_folder`) y todo el resto de comandos.
- `projects_dir.join(project_id)` con `".."` o con una ruta absoluta (`join` reemplaza la base) devuelve un directorio arbitrario. `delete_project("..")` hace `remove_dir_all` del padre de la carpeta de proyectos; `delete_project("/home/usuario/algo")` borra esa ruta. `p2p.check_permission` no protege (en local no hay sesión y se concede). No existe ninguna función de validación de ids en el repo.
- Arreglo: validar en `project_dir` que el id sea un UUID (o `[A-Za-z0-9_-]+`, sin separadores ni `..`) y devolver error si no.

## 7. Comandos que aceptan rutas arbitrarias y alcance de Tauri demasiado amplio
- Gravedad: media-alta. Certeza: confirmado.
- `commands/fs_commands.rs:5-21` (`read_text_file`, `read_binary_file`, `write_binary_file` sin ningún filtro), `commands/project_commands.rs:` `zip_project(output_path)`, `src-tauri/capabilities/default.json` (`fs:allow-write/remove/rename/read` con scope `$HOME/**`, `$TEMP`, `/tmp/**`), `src-tauri/tauri.conf.json:27-41` (`csp: null` y `assetProtocol` con `$HOME/**`).
- Cualquier script que se ejecute en el webview (CSP desactivada) puede leer `~/.ssh`, `~/.config`, sobrescribir `~/.bashrc` o borrar el home por tres vías (comandos propios, plugin fs, protocolo asset). Los comandos propios además se saltan el cifrado de proyecto en la dirección de escritura.
- Arreglo: reducir el scope de fs/asset a la carpeta de proyectos y a los directorios elegidos por diálogo, quitar `read_*`/`write_binary_file` genéricos o exigir que la ruta venga de un diálogo, y definir una CSP.

## 8. Rutas de archivo guardadas en `project.json` se usan sin sanear al borrar/convertir (proyectos `.tix`/P2P no confiables)
- Gravedad: media-alta. Certeza: confirmado el uso sin sanear; la entrada hostil es plausible (importar un `.tix`, recibir imágenes por P2P).
- `store/images.rs:927` (`delete_image`), `store/images.rs:1000-1036` (`convert_project_images`: `images_dir.join(file_name)` y `remove_file`), `store/videos.rs:701-708` (`delete_video`), `store/audio.rs:244,262` (`delete_audio`/`get_audio_file_path`), `store/tabular.rs:250`, `store/inference.rs:179`, `commands/image_commands.rs:75` (sync al doc P2P).
- `import/tix.rs` extrae con `enclosed_name()` (bien), pero luego conserva el `project.json` del archivo tal cual, incluidos los campos `file`. Un `file: "../../../.bashrc"` o una ruta absoluta (el `join` la sustituye) hace que "borrar imagen" o "convertir formato" elimine un archivo ajeno. Sólo `get_image_file_path` usa `safe_join`.
- Arreglo: sanear/rechazar `file` al leer un proyecto importado (o aplicar `safe_join` en todos los puntos de borrado/lectura).

## 9. `with_project_mut` escribe a disco con el candado global de la caché tomado (C2 de la auditoría previa sigue presente)
- Gravedad: media. Certeza: confirmado.
- `store/projects.rs:590-605`, `store/state.rs:162-174` (`flush_project` mantiene `cache.lock()` durante `io::write_project`), y `store/io.rs:573-580`.
- Cada guardado de anotaciones reserializa el `project.json` completo (`serde_json::to_string`) y lo escribe mientras todos los demás comandos esperan el mutex. Con máscaras en base64 el archivo puede ser de cientos de MB: cada cambio de imagen congela cualquier otra lectura (galería, miniaturas, etc.) y el hilo del runtime. No hay escritura diferida/agrupada.
- Arreglo: serializar bajo el candado, soltar, escribir fuera; o mover el flush a `spawn_blocking` con agrupación (debounce) por proyecto.

## 10. `write_project` sigue sin `sync_all` ni copia de seguridad (C1 sigue presente)
- Gravedad: media. Certeza: confirmado.
- `store/io.rs:~203-217` (`escribir_archivo`): `fs::write(tmp)` + `rename`, sin `sync_all` del archivo ni del directorio, y sin `project.json.bak`.
- Un corte de energía justo tras el rename puede dejar `project.json` de 0 bytes o truncado en ext4/XFS/NTFS, perdiendo todo el etiquetado. `recovery.rs` sólo reconstruye desde las imágenes: pierde las anotaciones. La misma ruta sin fsync la usa `timeseries.rs:121-128`.
- Arreglo: `File::sync_all()` antes del rename y fsync del directorio; rotar una copia `project.json.bak` antes de sustituir.

## 11. Un `project.json` ilegible hace desaparecer el proyecto de la lista sin avisar
- Gravedad: media. Certeza: confirmado.
- `store/projects.rs:172-198` (`list_projects`: `Err(e) => { log::warn!; continue; }`).
- Si el JSON está truncado/corrupto, el proyecto simplemente no aparece en la grilla; el usuario cree que lo perdió y no se le ofrece `restore_workspace`. Los datos siguen en disco.
- Arreglo: devolver una tarjeta "dañado" con el error y un botón de recuperación en vez de omitirlo.

## 12. Un proyecto escrito por una versión más nueva se degrada al guardar (campos desconocidos descartados)
- Gravedad: media. Certeza: confirmado (sin `flatten` ni aviso de versión).
- `store/io.rs:362-366` (`migrate_project` sólo actúa si `version < CURRENT_VERSION`), `store/project_file.rs:43-78` (sin `#[serde(flatten)]` ni `deny_unknown_fields`).
- Abrir con una versión antigua de Annotix un proyecto de versión > 11 funciona, pero el primer `with_project_mut` reescribe `project.json` sin los campos que no conoce (y con el mismo número de versión), perdiendo datos de las funciones nuevas sin ningún aviso.
- Arreglo: si `version > CURRENT_VERSION`, abrir en modo sólo lectura o rechazar con un mensaje claro.

## 13. Un fallo en una subida masiva deja archivos huérfanos y descarta el lote entero
- Gravedad: media. Certeza: confirmado.
- `store/images.rs:575-594` (`upload_images_with_progress`: `new_entries.push(r?)` después de que `par_iter` ya escribió todos los archivos) y `:546-549` (`get_image_dimensions(&dest)` falla tras escribir `dest`); igual en `upload_image_bytes` (`:640-690`).
- Si una de N imágenes no decodifica, el comando devuelve error para el lote, pero las N-1 buenas (y la mala) ya están en `images/` y nunca se registran: espacio perdido y el usuario las vuelve a subir, duplicando. Cuando la extensión coincide con el formato destino se copian los bytes crudos sin validar que sean una imagen.
- Arreglo: registrar las que sí salieron bien y devolver la lista de fallos; borrar el destino si falla la lectura de dimensiones.

## 14. Comandos síncronos con E/S pesada se ejecutan en el hilo principal de Tauri
- Gravedad: media. Certeza: confirmado (semántica de `#[tauri::command]` sin `async`).
- `commands/image_commands.rs:~250` (`convert_project_images`), `commands/project_commands.rs` (`zip_project`, `list_projects`, `get_project`), `commands/image_commands.rs:~125` (`get_image_data`), `commands/video_commands.rs:~87` (`upload_video` hace `std::fs::copy` de un vídeo entero dentro de un `async fn` sin `spawn_blocking`).
- Convertir miles de imágenes o comprimir un proyecto con vídeos congela la ventana minutos; `zip_project` además lee cada archivo entero a memoria (`std::fs::read`) antes de escribirlo.
- Arreglo: marcarlos `async` con `spawn_blocking` y comprimir por flujo.

## 15. Las miniaturas, vídeos y audios de un proyecto cifrado se guardan en claro
- Gravedad: media. Certeza: confirmado.
- `commands/video_commands.rs:560` (`thumb.save(&thumb_path)`), `:87` (`std::fs::copy` del vídeo), `store/audio.rs:137` (`copy` del audio) y `:414` (`std::fs::write` del TTS grabado), `store/tabular.rs:43` (copia del CSV).
- El resto de rutas usa `io::escribir_ruta`/`cifrar_para_ruta`, pero estas no: en un proyecto con vault activo las miniaturas de fotogramas, el vídeo original, el audio y los CSV quedan legibles en disco, lo contrario de lo que promete el cifrado (y `leer_ruta` los leerá bien por no tener la marca). Ver también `docs` de cifrado.
- Arreglo: pasar todas por `escribir_ruta`/`guardar_imagen`, o documentar explícitamente qué queda en claro.

## 16. `recovery.rs` trata un proyecto cifrado bloqueado como JSON corrupto y lo "reconstruye"
- Gravedad: media. Certeza: sospecha (no se verificó qué candidatos propone `scan_workspace`).
- `store/recovery.rs:456-470`: `io::read_project` devuelve `ERROR_BLOQUEADO` para un proyecto cifrado cerrado; el `Err(e)` se interpreta como "JSON ilegible", se renombra `project.json` a `project.json.corrupt` y se reconstruye vacío desde `images/`. El archivo ya no se detecta como vault y el proyecto aparece sin anotaciones.
- Arreglo: comprobar `sesion::esta_bloqueado`/`ERROR_BLOQUEADO` y saltarse el proyecto antes de renombrar nada.

## 17. `get_thumbnail_data` y otros comandos usan el id del front para construir rutas
- Gravedad: media-baja. Certeza: confirmado.
- `commands/image_commands.rs:177-190` (`format!("{id}.jpg")` sin validar; con `id = "../../x/y"` lee `…/x/y.jpg`, que además pasa por `leer_ruta`), `store/timeseries.rs:93-97, 110, 132, 143` (`{ts_id}.json` para leer, escribir y borrar, id procedente del front en parte de los comandos).
- Alcance limitado a una extensión fija, pero permite leer/borrar/escribir `.jpg`/`.json` ajenos. Mismo origen que los hallazgos 5 y 6.
- Arreglo: validar ids como UUID en un solo punto.

## 18. La caché de proyectos diverge del disco cuando falla el flush
- Gravedad: media-baja. Certeza: confirmado.
- `store/projects.rs:590-605` y `:610-628`: se aplica la mutación a la caché y se marca `dirty=true`, luego `flush_project` falla (disco lleno, permisos) y el comando devuelve error al front. La UI muestra el cambio como fallido, pero la caché lo conserva y se persistirá junto con el siguiente guardado que sí funcione (el usuario "deshizo" algo que reaparece). Además, si el cierre `f` entra en pánico a mitad de mutar, el mutex queda envenenado y todos los comandos posteriores fallan con "poisoned" hasta reiniciar la app.
- Arreglo: aplicar la mutación a una copia, escribir, y sólo entonces sustituir la caché (o revertir en error).

## 19. La caché de proyectos no tiene límite y `read_project_file` clona el proyecto entero (C3 sigue presente)
- Gravedad: baja-media. Certeza: confirmado.
- `store/state.rs:19-30, 180-184`; `store/projects.rs:~655` (`read_project_file` clona `ProjectFile` completo).
- Todos los proyectos abiertos en la sesión permanecen en memoria con sus máscaras base64; cada exportación o consulta que llama a `read_project_file` duplica el pico de memoria. Sólo se evicta al borrar.
- Arreglo: desalojo LRU y devolver `Arc`/referencias para las lecturas grandes.

## 20. `delete_project` no detiene extracciones, entrenamientos ni sesión P2P del proyecto
- Gravedad: baja-media. Certeza: sospecha.
- `store/projects.rs:558-572`.
- Sólo evicta de caché y borra la carpeta. Un hilo de extracción de vídeo en curso ejecuta `create_dir_all(images_dir)` en `prepare_image_entry` (`store/images.rs:437`) y recrea `images/` en una carpeta sin `project.json`; una sesión P2P o entrenamiento seguirá apuntando a la ruta. Queda una carpeta fantasma que `scan_workspace` ofrece luego como "recuperable".
- Arreglo: cancelar extracciones/entrenamientos/P2P del proyecto antes de borrar y no usar `create_dir_all` sobre un proyecto inexistente.

## 21. Comando del front inexistente: `export_ljspeech`
- Gravedad: baja. Certeza: confirmado.
- `src/features/audio/components/TtsProgress.tsx:72` invoca `export_ljspeech` con `{ projectId, outputPath }`; no hay ningún `#[tauri::command]` con ese nombre (sólo la función de `export/audio_export.rs:65`, alcanzable vía `export_dataset` con formato `ljspeech`).
- El botón de exportar LJSpeech no hace nada y el error sólo va a `console.error`.
- Arreglo: llamar a `export_dataset` con el formato `ljspeech` o registrar el comando.

## 22. `resume_p2p_session` lee y parsea todos los proyectos al arrancar y usa el `id` del JSON, no el de la carpeta
- Gravedad: baja. Certeza: confirmado (rendimiento) / sospecha (id distinto de la carpeta).
- `lib.rs:603-640`: `io::read_project(&path)` completo (con migración y escritura incluidas) de cada carpeta hasta hallar una con `p2p`; usa `pf.id`. `list_projects`, `ProjectSummaryRaw` y el resto asumen que carpeta == id: si una carpeta fue copiada o recuperada con un id distinto, `project_dir(pf.id)` apunta a otra carpeta y "Proyecto no encontrado". Ver también `dir_size` (`commands/storage_commands.rs:~35`), que sigue enlaces simbólicos con `metadata()` y puede recursar sin fin ante un bucle de symlinks.
- Arreglo: usar `read_project_summary` (que ya incluye `p2p`) y forzar `id == nombre de carpeta` al cargar.

---

## Partes del área que NO llegué a revisar
- `store/subjects.rs`, `store/agreement.rs`, `store/sam_models.rs` (sólo la ruta de copia), `store/inference.rs` más allá de las rutas, `store/project_file.rs` completo (no contrasté todos los campos serde con `src/lib/db.ts`; sólo `ClassDef` y los comandos de `tauriDb.ts` por nombre/argumentos con un script de comparación aproximado, sin discrepancias reales salvo el hallazgo 21).
- `commands/`: `audio_edit_commands.rs`, `pixel_commands.rs`, `sam_commands.rs`, `pdf_commands.rs`, `tts_commands.rs`, `crypto_commands.rs`, `contract_commands.rs`, `study_commands.rs`, `augmentation_commands.rs`, `automation_commands.rs`, `medical_commands.rs`, `csv_commands.rs` (sólo leí la cabecera), `settings_commands.rs` (sólo estructura), `video_commands.rs` salvo extracción/subida/borrado (bake y tracking sin revisar).
- `audit/` salvo `log.rs` (sin `cifrado.rs`, `verify.rs`); `utils/converters.rs`; `lib.rs` salvo el arranque P2P/serve; `import/` y `export/` (sólo `tix.rs` por sus rutas).
- `src/lib/tauriDb.ts` y `db.ts` leídos de forma parcial (primeras ~140 líneas de tauriDb, tipos de clase de db.ts).
- No revisé el flujo completo de migraciones v1→v2 (`migrate_v1_baked_bboxes_to_pixels`) ni proyectos de versiones antiguas reales.
