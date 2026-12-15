# Auditoría 07 — vídeo, galería, proyectos y núcleo de la interfaz

Solo lectura. Rutas relativas a `/home/nick/Escritorio/Proyectos/Annotix`. Resumen: 24 hallazgos (3 altos, 12 medios, 9 bajos).

Contraste con la documentación: de `docs/auditoria-timeseries-video.md` comprobé V1 (porcentaje a píxeles), V3 (posición frente a `frameIndex`), V5 (extrapolación), V6 (borrar caja interpolada), V7 (fallos silenciosos) y V12 (validación de fps). Siguen corregidos en el código. La interpolación TS (`src/features/video/utils/interpolation.ts`) y la Rust (`src-tauri/src/store/videos.rs:334-470`) son equivalentes, incluidos los extremos, «outside» y el caso del keyframe previo deshabilitado. De `docs/mejoras-ui.md` sigue pendiente lo que el propio documento lista (skeletons, status bar). No encontré nada nuevo ahí.

---

## ALTA

### 1. Borrar la última clase y añadir otra en la misma sesión reutiliza el id y hereda las anotaciones de la clase borrada
- Gravedad: alta. Certeza: confirmado.
- `src/features/projects/components/ClassManager.tsx:48` y `:64`; `src-tauri/src/store/projects.rs:430-436`.
- `handleAddClass` calcula `max(id)+1` sobre el borrador. Si se borra la clase con el id más alto y se añade otra antes de pulsar Guardar, la nueva recibe el mismo id que la borrada. En `save_classes`, `existing_ids.contains(&cls.id)` es cierto, así que `id_map` trata la clase nueva como la antigua y le remapea todas las anotaciones, tracks y eventos de audio de la clase borrada.
- Resultado: etiquetas de «tumor» pasan a ser, sin aviso, de la clase recién creada («artefacto», por ejemplo). Es corrupción silenciosa del dataset.
- Arreglo: asignar a las clases nuevas del borrador un id que no esté en el conjunto original del proyecto (por ejemplo un id negativo o temporal), y que `save_classes` solo remapee los ids que el cliente marque como existentes. Mejor aún, enviar `{oldId|null, name, color}` en vez de adivinar por el id.

### 2. Borrar una clase elimina en silencio anotaciones, tracks de vídeo enteros y eventos de audio, y deja las imágenes en estado «annotated» sin anotaciones
- Gravedad: alta. Certeza: confirmado.
- `src/features/projects/components/ClassManager.tsx:64-66`; `src/features/projects/components/ManageClassesDialog.tsx:220`; `src-tauri/src/store/projects.rs:450-475` (imágenes y tracks), `:482-495` (audio).
- No hay confirmación ni conteo de lo que se va a perder. Con una sola pulsación en la papelera y «Guardar» desaparecen todas las anotaciones de la clase, los tracks completos con sus keyframes y las anotaciones baked de los fotogramas. No hay deshacer.
- El bucle de imágenes solo hace `retain`: `img.status` queda en `"annotated"` y `img.annotated` conserva su fecha aunque `annotations` esté vacío. Para series temporales sí se corrige (`:497-506`), pero no para imágenes. Los recuentos de la galería, los filtros del servidor, el reparto de datos y las exportaciones ven imágenes «anotadas» sin etiquetas.
- Arreglo: contar en el diálogo cuántas anotaciones, tracks y eventos se pierden y pedir confirmación. En `save_classes`, poner `status="pending"` y `annotated=None` en las imágenes que se queden vacías, como ya se hace con las series.

### 3. `save_classes` no remapea `readings`, `rejected` ni los filtros de clase persistidos al reordenar o borrar clases
- Gravedad: alta (proyectos de lectura múltiple o con acuerdo entre evaluadores). Certeza: confirmado.
- `src-tauri/src/store/projects.rs:450-460` (solo toca `img.annotations`); estructuras en `src-tauri/src/store/project_file.rs:451` (`ReadingLayer.annotations: Vec<AnnotationEntry>`) y `:527` (`RejectedAnnotation.class_id`). Filtros: `src/features/core/store/uiStore.ts:91` (`projectFilters` persistido) y `clearProjectFilter` sin ningún uso en `src/`.
- Los ids de clase se renumeran por posición. La capa consolidada se remapea, pero las capas de cada lector (`readings[].annotations[].class_id`) y las etiquetas rechazadas conservan los ids viejos. Tras mover una clase o borrar otra, el acuerdo entre evaluadores se calcula contra clases equivocadas, y las capas de lectores mezclan etiquetas con la consolidada. Además, `projectFilters[projectId].classFilter.classIds` queda apuntando a clases distintas (o inexistentes) y la galería filtra por lo que no es. Los filtros de proyectos borrados nunca se limpian.
- Arreglo: recorrer también `readings` y `rejected` con el mismo `id_map`. Limpiar o remapear `classFilter` tras guardar clases y llamar a `clearProjectFilter` al borrar un proyecto.

---

## MEDIA

### 4. Borrar un vídeo mientras se extrae deja fotogramas huérfanos e invisibles en el proyecto
- Gravedad: media. Certeza: confirmado.
- `src-tauri/src/store/videos.rs:671-712` (`delete_video` no llama a `cancel_extraction`); `src-tauri/src/commands/video_commands.rs:561-566` y `:233-250`; `src/features/video/components/VideoCard.tsx:100-112`.
- La tarjeta permite borrar un vídeo en estado `extracting`. El hilo de extracción sigue vivo. En el siguiente lote de 50, `commit_image_entries` añade al proyecto imágenes con `video_id` de un vídeo ya inexistente, y solo después `update_video_status` falla con «video no encontrado». Esas imágenes no salen en la galería (se filtran por `videoId`), pero siguen en `project.json`, en las exportaciones y en el entrenamiento.
- Arreglo: `delete_video` debe pedir la cancelación y esperar a que el hilo termine (`end_extraction`). Alternativa o complemento: que `commit_image_entries` compruebe que el vídeo aún existe.

### 5. Un fallo en una sola imagen aborta toda la subida por lote, deja archivos huérfanos y el usuario no ve ningún error
- Gravedad: media. Certeza: confirmado.
- `src-tauri/src/store/images.rs:516-596` (`par_iter` y después `r?`); `src/features/gallery/components/ImageUploader.tsx:82` (`console.error` y nada más); mismo patrón en `src/hooks/useFileDrop.ts:54` y `src/features/projects/components/CreateProjectDialog.tsx:178`.
- Si una de 50 imágenes está corrupta, el resto ya se copió a `images/` por rayon, pero ninguna entra en `project.json`. Esos archivos quedan huérfanos y nadie los limpia (solo existe limpieza para fotogramas de vídeo). La interfaz no muestra el error: la galería simplemente no cambia.
- Arreglo: aceptar las imágenes buenas, devolver la lista de fallos y mostrarla en un toast. Como mínimo, borrar los archivos ya escritos cuando el lote falla.

### 6. `cleanup_orphan_frames` corre antes de reservar la extracción y borra fotogramas y miniaturas de extracciones en curso
- Gravedad: media. Certeza: confirmado (por lectura; el caso concurrente exige dos extracciones solapadas).
- `src-tauri/src/commands/video_commands.rs:185` frente a `:187` (`begin_extraction`); borrado de miniaturas en `:290-302`.
- La limpieza se hace antes de comprobar si ya hay una extracción en curso para ese vídeo. Una segunda llamada (por ejemplo «reanudar» de otra tarjeta o un doble clic fuera del `isResuming` de la tarjeta) borra los archivos del lote en vuelo (hasta 49 fotogramas ya escritos y no confirmados) y luego falla con «ya hay una extracción». Peor, el bucle de miniaturas elimina toda miniatura cuyo id no esté en `project.json`, sea de este vídeo o de otro, así que extraer el vídeo B quita las miniaturas aún no confirmadas del vídeo A.
- Arreglo: hacer `begin_extraction` antes de limpiar. Limitar el borrado de miniaturas a los ids de los fotogramas huérfanos de este vídeo.

### 7. `activeClassId` queda obsoleto o se reinicia tras cambios de clases
- Gravedad: media. Certeza: confirmado en el núcleo; no revisé cómo lo valida el canvas (excluido).
- `src/App.tsx:154-158` (`ProjectView`, efecto con `[project]`); `ImageView` (`src/App.tsx:~340`) y `VideoView.tsx:101-105` solo inicializan si es `null`.
- Dos efectos opuestos. (a) En `ProjectView` cada recarga de `project` (cualquier `db:projects-changed`, p. ej. edición de clases o evento P2P) vuelve a poner la primera clase y pisa la elegida. (b) En `ImageView` y `VideoView`, tras `save_classes` los ids se renumeran por posición: el `activeClassId` guardado apunta a otra clase o a un id que ya no existe (si se borró la última), y las anotaciones nuevas se crean con ese id.
- Arreglo: validar `activeClassId` contra `project.classes` tras cada cambio y caer a la primera clase solo si ya no es válido. No resetear en cada recarga.

### 8. Borrar el último track (o todos) deja anotaciones «baked» huérfanas que se exportan, y el botón para limpiarlas desaparece
- Gravedad: media. Certeza: confirmado.
- `src/features/video/components/VideoView.tsx:249` (`isBboxProject && tracks.length > 0`); `src-tauri/src/store/videos.rs:810-840` (`delete_track` no toca las imágenes); `src-tauri/src/commands/video_commands.rs:945-980`.
- El bake quita las anotaciones `track_id` y reescribe solo al consolidar. Si el usuario borra todos los tracks, el botón «Consolidar» no se muestra, así que el bake que limpiaría los fotogramas es inalcanzable. Las cajas consolidadas anteriormente siguen en los fotogramas con su `track_id`, se exportan y se entrenan. Con tracks que sí existen, borrar uno deja sus cajas hasta el siguiente bake.
- Arreglo: mostrar el botón también con 0 tracks si hay anotaciones con `track_id`, o que `delete_track` retire sus anotaciones baked.

### 9. El tiempo mostrado de cada fotograma (`frameIndex / fps`) deriva de la realidad
- Gravedad: media. Certeza: confirmado por aritmética; no medí con un vídeo real.
- `src-tauri/src/commands/video_commands.rs:473`, `:497-500`; uso en `src/features/canvas/components/AnnotationCanvas.tsx:63` y `:1555` (`formatFrameTime`).
- `next_pts = pts + pts_interval` parte del pts del fotograma elegido, no de una rejilla ideal, y `pts_interval` es truncado. Con fuente a 30 fps y extracción a 4 fps el intervalo (7,5 fotogramas) se cumple como 8, es decir 0,267 s en lugar de 0,25 s. Tras 1000 fotogramas hay unos 17 s de desfase entre `frameIndex/fps` y el tiempo real. El índice es un contador, no se guarda el pts.
- Para datos médicos con marca de tiempo (ecografía, endoscopia) esto da un tiempo equivocado sin aviso.
- Arreglo: guardar el pts (ms) real en cada `ImageEntry` y mostrar ese, o seleccionar el fotograma más cercano a la rejilla `k / fps`.

### 10. `useTauriQuery` no descarta respuestas obsoletas (resultado de una consulta aplicado a otro contexto)
- Gravedad: media. Certeza: confirmado por lectura; no reproducido.
- `src/hooks/useTauriQuery.ts:21-36`.
- Cada `load()` hace `setData` si el componente sigue montado. No hay contador de versión como el que sí tiene `useCurrentImage`. Si cambian las dependencias (proyecto, vídeo, filtro de galería) con una carga en vuelo, o llegan dos eventos seguidos, la respuesta antigua puede llegar después y pisar a la nueva. Efectos: lista de imágenes con el filtro anterior, o tracks y fotogramas del vídeo anterior bajo el nuevo. El `data` previo tampoco se limpia al cambiar de deps. Con listas largas (`useImages`, `useVideoFrames`) la ventana es real.
- Arreglo: versión incremental por carga y descartar si no es la última; poner `data` a `undefined` cuando cambian las deps.

### 11. Los atajos globales se disparan con diálogos abiertos y con controles que no son `input` ni `textarea`
- Gravedad: media. Certeza: confirmado por lectura.
- `src/features/core/hooks/useKeyboardShortcuts.ts:22-30`; `src/features/video/components/VideoView.tsx:113`; `src/features/core/components/Shortcutkeys.tsx:20`; `src/features/core/utils/ShortcutsManager.ts:629-635`; búsqueda de `role="dialog"`/`aria-modal` en `src/`: ninguna comprobación.
- Solo se ignoran `INPUT`, `TEXTAREA` y contenteditable. Con un diálogo Radix abierto (Gestionar clases, confirmaciones, ajustes) y el foco en un botón, un `select` o un trigger, siguen activos: `g` (cambia el modo de galería), `h`, `s`, dígitos (cambian la clase activa), `Delete`/`Backspace` (borran anotaciones seleccionadas detrás del diálogo) y PageUp/PageDown (cambian de imagen). `VideoView` solo comprueba `HTMLInputElement`/`HTMLTextAreaElement`. `ConfirmDialog` no frena la propagación. `ManageClassesDialog` sí lo hace con `onKeyDown stopPropagation` en el contenido, pero no el resto.
- Arreglo: helper común `isTypingTarget(e)` que incluya `SELECT`, `[role=combobox]` y `closest('[role=dialog],[role=alertdialog]')`, usado en los tres sitios.

### 12. Las estadísticas excluyen los fotogramas de vídeo, dependen del filtro de galería y cuentan mal fondos y clases sin caja
- Gravedad: media. Certeza: confirmado.
- `src/features/gallery/hooks/useImages.ts:~55` (filtra `!img.videoId` y aplica filtros); `src/features/projects/components/ProjectStats.tsx:8-15`; `src/features/gallery/components/AnnotationInspectorModal.tsx:39-47`; `src/features/gallery/utils/annotationStats.ts:~170-184`; `src/features/gallery/components/ImageCard.tsx:140`.
- (a) `ProjectStats` y el inspector usan `useImages()`: no incluyen los fotogramas de vídeo, que en un proyecto de vídeo son casi todo el dataset, y respetan el filtro activo. Con `galleryFilter='annotated'` el progreso muestra 100 % y «Imágenes» es el número filtrado.
- (b) Las imágenes marcadas `isBackground` (negativos confirmados) se cuentan como «sin anotar»: se miden por `annotations.length > 0`, aunque `set_image_background` las pone en `annotated`. También salen con el icono «sin anotar» y en el filtro `unannotated`.
- (c) En `analyze`, `byClass` solo se rellena dentro de `if (box)`: las anotaciones de máscara, keypoints y landmarks no suman al recuento por clase, aunque sí a `totalAnns`.
- (d) No se distingue entre anotaciones de IA sin revisar (`origin`/`review`) y revisadas, así que el «progreso» sobreestima el trabajo humano.
- Arreglo: calcular las estadísticas en backend o con un hook sin filtros que incluya los fotogramas, y contar `isBackground` como completada.

### 13. Cada guardado de anotaciones provoca un refresco completo de la lista de imágenes en varios hooks a la vez
- Gravedad: media (rendimiento, sensible con miles de imágenes). Certeza: confirmado por lectura.
- `src-tauri/src/commands/image_commands.rs:261` (emite `db:images-changed` en cada `save_annotations`, incluso sin cambios); `src/features/gallery/hooks/useImages.ts`, `src/features/gallery/hooks/useImageNavigation.ts:5` (montado desde `useKeyboardShortcuts` en `src/App.tsx:543`), `src/features/gallery/components/ImageGallery.tsx:17`, `GalleryFilters.tsx:23`, `CompactGallery.tsx:82`, `ProjectStats`, `useClassCounts.ts:60`.
- Cada evento dispara varias llamadas `listImagesByProject`, y cada una serializa todas las imágenes con todas sus anotaciones: `useImages` se instancia al menos 3-5 veces en una vista de imagen, más `useClassCounts`, `useCurrentImage` y `useVideoFrames`. Guardar al navegar rápido encadena tormentas de recargas. Con 5 000 imágenes anotadas, cada flecha de teclado cuesta decenas de MB serializados.
- Arreglo: un único store con la lista (o el evento incluye `imageIds` y se parchea localmente, el campo ya viaja en el payload). Que `save_annotations` no emita si `!cambio.hubo_cambio()`.

### 14. Borrar un track no pide confirmación y destruye todos sus keyframes
- Gravedad: media. Certeza: confirmado.
- `src/features/video/components/VideoTrackPanel.tsx:370-375`; también `useVideoAnnotationBridge.ts:216-217` (la tecla Supr sobre el único keyframe borra el track entero).
- Una pulsación en el menú elimina el track y todo el trabajo de interpolación, sin deshacer. En el puente, borrar la única caja de un track (tecla Supr) borra el track completo, incluidas sus propiedades (clase, extend, interpolación).
- Arreglo: confirmación con el número de keyframes. En el puente, convertir en salida de escena en lugar de borrar el track.

### 15. «Sincronizar clases del modelo» reemplaza las clases sin remapear anotaciones
- Gravedad: media. Certeza: confirmado.
- `src/features/inference/components/InferencePanel.tsx:~101-104` (usa `projectService.update`, es decir `update_project`, y no `saveClasses`); `src-tauri/src/store/projects.rs:551-553`.
- `update_project` sobrescribe `pf.classes` tal cual: no renumera ni remapea. Las anotaciones, tracks y eventos conservan sus ids viejos y pasan a significar otra clase del modelo. La advertencia solo comprueba imágenes (`hasAnnotations` ignora tracks y audio) y no se puede deshacer. `useClasses.ts` (sin usos) hace lo mismo.
- Arreglo: pasar por `save_classes`, mapeando por nombre. Eliminar la ruta `update_project(classes)` o hacerla remapear.

---

## BAJA

### 16. Los atajos de clase por letra pisan atajos de herramienta y de track según el número de clases
- Gravedad: baja. Certeza: confirmado.
- `src/features/core/constants.ts:1`; `useKeyboardShortcuts.ts:111-119`; `VideoView.tsx:120-128`; `ShortcutsManager.ts` (`tool-obb` O, `tool-polygon` P, `mask-erase-toggle` E, `video-new-track` T).
- Con 13 o más clases la letra `e` selecciona la clase 13 en vez de alternar borrador; con 15 `t` selecciona clase en lugar de crear track en `VideoView`; con 19 `o` y con 20 `p` ocultan las herramientas OBB y polígono. Los proyectos biomédicos con muchas clases lo alcanzan. Además, en la vista de vídeo corren a la vez el manejador de `VideoView` y el global (dígitos aplicados dos veces con temporizadores distintos).
- Arreglo: no mapear letras a clases cuando choquen con un atajo de herramienta, o usar un modificador.

### 17. Reanudar extracción puede duplicar `frame_index`, y un fallo pone `total_frames` a 0 con fotogramas ya guardados
- Gravedad: baja. Certeza: sospecha (necesita borrar fotogramas ya extraídos por otra vía; no alcanzable desde la galería actual).
- `src-tauri/src/commands/video_commands.rs:176-183` (`existing_frames` = recuento de imágenes) y `:218`/`:230` (`update_video_status(..., "error", 0)`).
- La reanudación salta tantos fotogramas como imágenes hay, no `max(frame_index)+1`. Si falta alguno (borrado o P2P), el siguiente fotograma reextraído repite un `frame_index` ya existente y los keyframes quedan ambiguos. Tras un error, `total_frames=0` aunque haya fotogramas confirmados; `VideoCard.tsx:46` no carga la miniatura con `totalFrames===0` y el título dice «0 frames». Además se pierden los ≤49 fotogramas pendientes del lote y quedan huérfanos hasta la siguiente extracción.
- Arreglo: reanudar desde `max(frame_index)+1` y mantener `total_frames` con el recuento real.

### 18. `set_frame_reviewed` crea un «keyframe» con caja `0,0,0,0` habilitado
- Gravedad: baja ahora (comando registrado en `src-tauri/src/lib.rs:392` pero sin llamadas desde el front: `grep` no lo encuentra en `src/`); sería alta si se conecta. Certeza: confirmado por lectura.
- `src-tauri/src/store/videos.rs:911-945`.
- Para un fotograma interpolado sin entrada propia inserta `KeyframeEntry{bbox 0,0,0,0, is_keyframe:false, enabled:true}` en `track.keyframes`. `interpolate_bbox` (Rust y TS) no filtra por `is_keyframe`, así que ese cero se usa como punto real: el track se interpola hacia una caja vacía y el bake escribe una caja degenerada. Contradice su propio comentario («no debe convertir una interpolación en un keyframe»).
- Arreglo: guardar la revisión fuera de `keyframes` (set de frames revisados) o ignorar `is_keyframe == false` en la interpolación.

### 19. Rutas con proyecto, imagen o vídeo inexistentes dejan spinner eterno o pantalla en blanco
- Gravedad: baja. Certeza: confirmado.
- `src/App.tsx:146-153` (`ProjectView` muestra «cargando» si `!project`); `ImageView` devuelve `null` (`App.tsx:~327`); `VideoView.tsx:172-178` spinner si `!video`.
- `useCurrentProject` y `useCurrentVideo` devuelven `null` tanto durante la carga como cuando el id no existe (proyecto o vídeo borrado por P2P, enlace guardado). Nunca se redirige: queda un spinner indefinido o una vista vacía. `useTauriQuery` además se traga el error (`console.error`).
- Arreglo: distinguir carga de «no existe» (`isLoading` ya existe) y `navigate('/')`.

### 20. Las clases admiten nombres duplicados o vacíos
- Gravedad: baja. Certeza: confirmado.
- `src/features/projects/components/ClassManager.tsx:45-56` y `:90-94`; `ManageClassesDialog.tsx:220-229`; `src/features/projects/components/CreateProjectDialog.tsx:152-158`.
- `handleAddClass` no comprueba duplicados (ni sin mayúsculas) y el campo de nombre se puede vaciar al editar; `saveClasses` envía lo que haya. Las exportaciones a YOLO/COCO usan nombres como identificadores, y dos clases iguales se fusionan al importar o entrenar.
- Arreglo: validar en cliente y en `save_classes`.

### 21. Crear proyecto: la descripción se descarta y un fallo al subir las imágenes iniciales deja el diálogo abierto con el proyecto ya creado
- Gravedad: baja. Certeza: confirmado.
- `src/features/projects/components/CreateProjectDialog.tsx:98` (`description` nunca se envía), `:159-184`.
- `createProject` se ejecuta y, si `uploadFromPaths` falla, el `catch` solo hace `console.error`; el diálogo sigue abierto y pulsar «Crear» otra vez crea un segundo proyecto idéntico.
- Arreglo: cerrar y navegar tras crear, y avisar de la subida fallida por separado. Enviar o quitar el campo descripción.

### 22. `useFileDrop` sube imágenes soltadas a cualquier proyecto y los listeners de Tauri pueden duplicarse
- Gravedad: baja. Certeza: confirmado (tipo de proyecto); sospecha (duplicado de listeners, solo con StrictMode en desarrollo).
- `src/hooks/useFileDrop.ts:36-59` y `:61-89`; `src/features/gallery/components/ImageUploader.tsx:28-52`.
- (a) Soltar una imagen con un proyecto de audio, series temporales o tabular abierto la sube a ese proyecto: no hay comprobación del tipo (`ImageGallery` sí limita las subidas con `isCanvasImageProject`).
- (b) El patrón `promise.then(fn => unlisten = fn)` sin bandera `cancelled` filtra el listener si el efecto se limpia antes de que la promesa resuelva (StrictMode desmonta y vuelve a montar). En `useFileDrop` un listener extra procesa cada drop dos veces y sube cada imagen por duplicado. `useTauriPathDrop` ya lo hace bien.
- Arreglo: copiar el patrón `cancelled` de `useTauriPathDrop` y filtrar por tipo de proyecto.

### 23. `ManageClassesDialog` descarta el borrador al recargarse el proyecto
- Gravedad: baja. Certeza: sospecha.
- `src/features/projects/components/ManageClassesDialog.tsx:214-218`.
- El efecto depende de `project.classes`: cualquier `db:projects-changed` (P2P, otro diálogo) produce un array nuevo y sustituye el borrador mientras el usuario edita, perdiendo nombres, colores y orden a medias.
- Arreglo: inicializar solo al abrir (`open` pasa a `true`).

### 24. Si el filtro oculta la imagen actual, la navegación anterior/siguiente se rompe; `CompactGallery` no está virtualizada
- Gravedad: baja. Certeza: confirmado.
- `src/features/gallery/hooks/useImageNavigation.ts:8-24`; `src/features/gallery/components/CompactGallery.tsx:131-139`.
- Con el filtro «sin anotar» activo, al anotar la imagen actual desaparece de la lista: `currentIndex` pasa a `-1`, «anterior» se deshabilita, y «siguiente» salta a la primera imagen de la lista y no a la vecina. `currentImageId` sigue apuntando a una imagen oculta. Por otra parte, `CompactGallery` monta un `ImageCard` por imagen (el panel normal sí usa `@tanstack/react-virtual`): con miles de imágenes el modo compacto crea miles de nodos y de `IntersectionObserver`.
- Arreglo: guardar el índice de la imagen en la lista completa y navegar al vecino más cercano visible. Reutilizar `ImageGrid` virtualizado en horizontal.

---

## Sospechas menores que no llegué a convertir en hallazgo
- `src/features/video/hooks/useVideoNavigation.ts:50-70` (`position` por cercanía): si `currentFrameIndex` no existe entre los fotogramas, el lienzo muestra el más cercano pero las ediciones se guardan en `currentFrameIndex`, que es otro índice. Solo ocurre si el primer fotograma no tiene `frame_index` 0.
- `src/features/video/components/VideoTrackPanel.tsx:63-71` (`rangoDeTrack`) ignora los huecos por salida de escena que sí dibuja `trackSpans` en la línea de tiempo; el filtro «solo este fotograma» enseña tracks que ese fotograma no cubre.
- `src/features/gallery/components/ImageCard.tsx:52-109`: la miniatura no se invalida cuando cambia el contenido de la imagen con el mismo id (conversión de formato, re-ventaneo médico); URL idéntica, caché del webview.
- `src/features/core/store/uiStore.ts:135-150`: `setCurrentProjectId` pone `currentImageId=null` sin llamar a `runBeforeImageChange`, y `ImageView` lo invoca en cada cambio de imagen antes de `setCurrentImageId` (`App.tsx:~322`). El canvas lee el estado al guardar el borrador; no lo verifiqué porque el canvas queda fuera.
- `useKeyboardShortcuts.ts:88`: el efecto se vuelve a montar con cada cambio de `annotations` y cancela el temporizador de 400 ms del buffer de dígitos sin vaciarlo; la clase de varios dígitos se aplica con la siguiente tecla.

## Partes del área que NO revisé (o solo por encima)
- `src/features/video/components/VideoTimeline.tsx` desde la línea 200 (render de pistas y rombos), `VideoTrackPanel.tsx` (menús de interpolación/extend) y `src-tauri/src/tracking*` (`track_step`, `simplify_trajectory`).
- `src-tauri/src/p2p/sync.rs` en lo relativo a vídeo y tracks, y las interacciones P2P con bloqueos de imagen.
- `src/features/projects/components/ProjectTypeWizard.tsx`, `data/wizardConfig.ts`, `ProjectCard.tsx` (salvo borrado), `ProjectList.tsx`, `MultiProjectInspectorModal.tsx`, `EncryptionPanel.tsx`, `ProjectSettingsDialog.tsx` (conversión de formato).
- `src/features/core/components/Header.tsx`, `ErrorBoundary.tsx`, `ShortcutsModal.tsx`, `SplashScreen.tsx`, `StorageIndicator.tsx`, `UpdateBanner.tsx` y el cuerpo de `ShortcutsManager.ts` (persistencia de atajos personalizados, colisiones al rebindear).
- `src/features/gallery/components/ClassFilterControls.tsx` (más allá del arranque), `GalleryFilters.tsx` (inferencia por lotes) y `AnnotationInspectorModal.tsx` (render).
- `get_video_info`/extracción con vídeos rotados (metadato de rotación), sin pts o de frame rate variable; el decodificador no aplica rotación y con `pts` nulo solo se extrae un fotograma (`video_commands.rs:496`, `unwrap_or(0)`): sospecha sin comprobar.
- Medición real: no ejecuté builds, tests ni vídeos, así que los hallazgos 9 y 10 se apoyan en lectura y aritmética.
