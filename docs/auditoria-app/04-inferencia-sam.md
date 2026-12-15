# Auditoría 04: inferencia y asistencia con SAM

Alcance: `src-tauri/src/inference/`, `commands/{inference,sam,serve,contract}_commands.rs`, `contract/`, `serve/`, `store/inference.rs`, `store/sam_models.rs` y el front en `src/features/{inference,sam}`.
Nada se ejecutó (sin cargo, builds ni tests). Todos los hallazgos salen de leer el código y seguir el flujo.
Ruta base: `/home/nick/Escritorio/Proyectos/Annotix/`. Los números de línea son aproximados (±3).

---

## ALTA

### 1. Relanzar la inferencia borra todas las anotaciones `source == "ai"`, incluidas las ya revisadas y aceptadas
- Gravedad: alta. Certeza: confirmado.
- `src-tauri/src/inference/runner.rs:925` (batch ONNX) y `:954` (ruta Python). Origen del problema: `src-tauri/src/store/inference.rs:~370`.
- Los dos flush hacen `img.annotations.retain(|a| a.source != "ai")` antes de añadir lo nuevo.
- `convert_predictions_to_annotations` crea anotaciones aceptadas con `source: "ai"`, `review: "accepted"` y el `modelId` (`store/inference.rs:~355`).
- El canvas también puede dejar `source: "ai"` en anotaciones corregidas.
- Si el usuario revisa o corrige anotaciones propuestas por el modelo y luego vuelve a lanzar inferencia, ya sea una imagen o un lote desde la galería, se pierden esas anotaciones y su procedencia. El `review` y el `reviewed_by` no se respetan.
- Esto invalida lo que el contrato de modelo cuenta como "aceptado/corregido". El lote del 50 en 50 pisa imágenes que el usuario está editando.
- Arreglo: solo reemplazar las `ai` con `review == "unreviewed"` (o sin review). Conservar las aceptadas y corregidas, y no añadir duplicados sobre ellas.

### 2. Ejecución de código arbitrario: `eval()` sobre metadatos ONNX, `.pt` (pickle) sin validar e inyección en el script Python
- Gravedad: alta. Certeza: confirmado.
- `src-tauri/src/inference/scripts.rs:351` (`eval(prop.value)`). También `:11` y `:79` (`device`), y `:15-30` (rutas dentro de `r"..."`). Se invoca desde `commands/inference_commands.rs:~50-110`.
- `generate_detect_metadata_script` evalúa con `eval()` el valor de `metadata_props["names"]` del `.onnx` cuando no empieza por `{`. El valor viene del propio archivo del modelo, así que un ONNX descargado o compartido ejecuta Python con los permisos del usuario.
- Se llega a ese `eval` cuando la inspección nativa no devuelve nombres de clase (`detect_model_metadata`, en cualquier `.onnx` sin `names` y con forma no reconocida).
- `YOLO(model_path)` sobre `.pt` carga un pickle sin ninguna comprobación. Es inherente al formato, pero la app lo presenta como un formato más de subida.
- `config.device` viene del front y se interpola en el código Python con solo comillas (`format_device`, ruta `d =>`). Una cadena con `"` ejecuta código arbitrario. El front la fija desde un store persistido (`annotix-inference-config`), pero el comando `start_batch_inference` lo acepta de cualquier origen, incluido el servidor MCP si llama a ese comando.
- Las rutas de imagen y de modelo van en `r"{path}"`. Un nombre de archivo con `"` rompe el script o permite inyección. Los nombres de imagen los pone el usuario al importar.
- Arreglo: sustituir `eval` por `ast.literal_eval` o JSON estricto. Pasar rutas y device por `argv` o por un JSON en archivo, no por interpolación. Validar `device` contra una lista (`cpu|mps|cuda[:N]|N`). Avisar al usuario antes de cargar `.pt` o preferir `.onnx`.

### 3. SAM refinamiento (y AMG) puede aplicar el embedding o la máscara de OTRA imagen
- Gravedad: alta. Certeza: confirmado.
- `src-tauri/src/commands/sam_commands.rs:131` (`sam_predict` no recibe ni valida `image_id`/`project_id`). También `:70-120`, `:377` (`sam_accept_refine` y su stash `refine` global).
- Front: `src/features/canvas/components/AnnotationCanvas.tsx:~279` (el encode al cambiar de imagen solo hace `console.error` si falla) y `src/features/sam/components/SamRefineLayer.tsx` (no reinicia nada al cambiar de imagen).
- `sam_predict` usa lo que haya en `SamState.cache`. Si `sam_encode_image` de la imagen B falla (decodificación, OOM, sesión), la caché sigue siendo la de A. El usuario hace clic en B y recibe una máscara calculada con el embedding de A, sin ningún aviso en la UI.
- El efecto de encode llama a `setSamCandidates([])` y `setSamHover(null)` al cambiar de imagen, pero NO limpia `refinePoints`, `refineBbox` ni `refinePrediction`. La predicción visible de A queda sobre B. Con la tecla de clase, `samAcceptRefine` genera una anotación con la geometría de A (`orig_size` de A) y se añade a B.
- `useSamAutoGenerate` hace `setCandidates(masks)` al terminar sin comprobar que `imageId` sigue siendo el actual. Como AMG tarda mucho, es fácil terminar sobre otra imagen.
- Arreglo: `sam_predict` y `sam_accept_refine` deben recibir `projectId` e `imageId` y rechazar si no coinciden con la caché. Al fallar el encode hay que vaciar la caché. El front debe llamar a `resetRefine()` y comprobar el `imageId` vigente antes de aplicar resultados.

### 4. OBB: los esquemas de datos del backend no coinciden con los del front (inferencia y SAM)
- Gravedad: alta. Certeza: confirmado.
- Inferencia: `src-tauri/src/inference/runner.rs:796-798` y `ort_runner.rs:668-672`. SAM: `src-tauri/src/inference/sam/conversion.rs:~75-100` y `:221` (`theta = uy.atan2(ux)`). Front: `src/lib/db.ts:162-168` (`OBBData`: centro, `rotation` en GRADOS).
- La inferencia ONNX OBB emite `{x,y,width,height,angle}` con `x,y` en la esquina sup-izq de la caja sin rotar y el ángulo en radianes. El front espera centro y `rotation` en grados. La anotación llega sin `rotation` (queda `undefined`/NaN) y con el origen desplazado.
- SAM→OBB emite `rotation` en radianes (el comentario del módulo dice "radianes"), pero el front lo interpreta como grados. Una caja girada 45° (0.785 rad) se dibuja casi sin rotar.
- `store/inference.rs:433-446` comprueba `x,y,width,height` antes que `angle`, así que una predicción OBB queda tipada como `bbox`. La rama `angle` es inalcanzable.
- Arreglo: unificar en un solo formato (centro, `rotation` en grados) y convertir en el backend. Probar con un test de ida y vuelta contra `OBBData`.

### 5. Preprocesado distinto al del entrenamiento: CLAHE/fundus ignorados en ONNX, y `fundus_crop` descoloca las cajas en la ruta Python
- Gravedad: alta (orientación biomédica). Certeza: confirmado.
- `src-tauri/src/inference/runner.rs:75-84` (solo `log::warn!`). `src-tauri/src/inference/scripts.rs:203-215` y `:235`.
- ONNX: si el modelo se entrenó con CLAHE o recorte de fondo de ojo, la inferencia nativa lo ignora y solo deja un aviso en el log. El usuario no ve nada y obtiene resultados degradados sin saberlo.
- Python con `fundus_crop`: `_fundus_crop` devuelve `img[y:y+h, x:x+w]`, se guarda como JPEG temporal y se predice sobre él. Las cajas y polígonos que vuelven están en coordenadas de la imagen RECORTADA, pero se guardan contra la imagen original sin sumar `(x, y)` y sin reescalar. Todas las anotaciones salen desplazadas.
- Además la condición `x > 2%` o `y > 2%` hace que el recorte solo se aplique en algunos casos, y el desplazamiento depende de la imagen.
- Arreglo: devolver el offset del recorte desde `_apply_preprocess` y sumarlo a todas las geometrías. En ONNX, implementar CLAHE o recorte, o bloquear la ejecución con un error visible (no un `warn`) cuando el modelo declara ese preproceso.

### 6. Preprocesado ONNX: `resize` directo (estirado) sin letterbox
- Gravedad: alta. Certeza: confirmado en el código. La magnitud de la degradación no se midió.
- `src-tauri/src/inference/ort_runner.rs:313-329` y `:58-74` (`fast_resize_to_rgb8` a `size × size`).
- Los modelos Ultralytics se entrenan y se evalúan con letterbox: mantienen la proporción y rellenan con gris 114. Aquí cualquier imagen no cuadrada se deforma antes de entrar al modelo, y el parser normaliza las cajas dividiendo por `isz`, así que las coordenadas son coherentes con el estiramiento. El problema es de calidad: el modelo ve objetos distorsionados.
- Efecto en imágenes médicas panorámicas, histología y radiografías 4:3, 3:2 o 16:9: baja el recall y desplaza las cajas.
- La ruta Python usa el predictor de Ultralytics, que sí hace letterbox. El mismo modelo da resultados distintos según sea `.pt` u `.onnx`.
- Arreglo: letterbox con relleno 114, guardando escala y offsets, y deshacer en los parsers. Usar el tamaño real de entrada del modelo (ver #25).

### 7. Pose y clasificación: el formato de `data` no se ajusta a los tipos del front
- Gravedad: alta. Certeza: confirmado.
- `src-tauri/src/inference/runner.rs:799-811` (keypoints), `:874-896` (clasificación). Front: `src/lib/db.ts:128-176`.
- Keypoints: se guarda `data.keypoints = [{x,y,confidence}]`. El front espera `KeypointsData { points: [{x,y,visible,name}], skeletonType }`. Una anotación sin `points` puede romper el render o quedar invisible. Además no se aplica el umbral de visibilidad: `confidence` no se traduce a `visible`.
- Clasificación: se guarda un `bbox` con `{x:0,y:0,width:1.0,height:1.0}`. Las detecciones se desnormalizan a píxeles pero esta no (`runner.rs:881`), así que queda una caja de 1 px. El front espera `ClassificationData { labels }`.
- Solo se guarda la clase top-1, y se pierde la lista de clases sobre umbral.
- Arreglo: construir los `data` con los tipos reales del front y desnormalizar la clasificación. Probar con `serde` contra los tipos TS generados.

---

## MEDIA

### 8. Dimensiones y orientación inconsistentes: imágenes cifradas y EXIF
- Gravedad: media. Certeza: confirmado (cifrado); sospecha (EXIF).
- `src-tauri/src/inference/runner.rs:200` (`image::image_dimensions(image_path)`), comparado con `ort_runner.rs:314` (`abrir_imagen`, que sí descifra).
- En proyectos cifrados `image_dimensions` lee los bytes crudos del disco y devuelve `None`. El fallback es `(1.0, 1.0)`: las detecciones, que vienen normalizadas 0..1, se guardan como si fueran píxeles. Resultado: cajas de ~1 px.
- La ruta Python pasa la ruta del archivo directamente a Ultralytics, que lee el texto cifrado y falla.
- EXIF: ni `image::load_from_memory` ni `image_dimensions` aplican la orientación EXIF, mientras que el navegador sí la aplica al mostrar la imagen en el canvas. En JPEG con orientación 6 u 8 las coordenadas de inferencia y de SAM (`sam/preprocess.rs`) quedan transpuestas respecto a lo que el usuario ve. No lo verifiqué contra el canvas, y el mismo desajuste afecta a cualquier otro módulo que decodifique con `image`.
- Arreglo: obtener `(w,h)` del mismo buffer decodificado que se usa para el tensor. Aplicar la orientación EXIF en un único punto, `abrir_imagen`.

### 9. Servidor LAN: recorrido de directorios por `image_id` en la ruta de miniaturas
- Gravedad: media. Certeza: confirmado por lectura del código. Depende de que axum decodifique `%2F` en `Path<String>`, que es su comportamiento documentado.
- `src-tauri/src/serve/routes.rs:~255-262` (`thumbnail`: `project_dir.join("thumbnails").join(format!("{}.jpg", image_id))`).
- `image_id` viene de la URL. Un cliente con token puede pedir `..%2F..%2F<otro-proyecto>%2Fthumbnails%2F<id>` y leer miniaturas `.jpg` de proyectos NO compartidos. `check_project` solo valida `project_id`. `leer_ruta` descifra si la sesión tiene la clave. También sirve cualquier `.jpg` accesible del disco con esa ruta relativa.
- Arreglo: rechazar `image_id` que no sea UUID o que contenga `/`, `\` o `..`. Resolver la imagen por el índice del proyecto en vez de construir la ruta a mano.

### 10. Servidor LAN: HTTP en claro, escucha en 0.0.0.0 y token en la URL
- Gravedad: media. Certeza: confirmado.
- `src-tauri/src/serve/server.rs:~178` (`find_available_port` enlaza `0.0.0.0`) y `:49-52` (`urls_with_token`).
- Hay token de 256 bits y comparación en tiempo constante, lo cual está bien. Pero todo (imágenes clínicas, anotaciones, token) viaja sin cifrar por la red local, y el token va en la query. Cualquier equipo de la misma red lo puede capturar, y queda en historiales y logs.
- Las imágenes se sirven con `Cache-Control: public, max-age=3600`.
- `POST .../annotations` acepta `AnnotationEntry` completos, así que un cliente remoto puede fijar `source`, `review` o `model_id`, y falsear la procedencia que usa el contrato.
- Arreglo: documentar o avisar en la UI de que no se debe usar con datos de pacientes fuera de una red de confianza. Preferir cabecera `Authorization` frente a la query, usar `Cache-Control: private, no-store`, y fijar `source`/`review` en el servidor.

### 11. MedSAM (variante Transformers.js): máscaras mal escaladas en imágenes no cuadradas y caja codificada con etiquetas 2/3
- Gravedad: media. Certeza: sospecha. Es una inferencia a partir del código y de los comentarios del propio módulo. La forma real de la salida la dicta el modelo y no se ejecutó.
- `src-tauri/src/inference/sam/decoder.rs:~250-300` (`run_decoder_transformers`) y `sam_commands.rs:131-230`. También `amg.rs:~125-135`, `postprocess.rs:~60-83` y el front `SamRefineLayer.tsx:20-55`.
- El doc del decoder dice que esta variante devuelve las máscaras a 256×256 sin escalar. En el export de SAM, esa rejilla cubre la imagen de 1024×1024 CON padding (derecha/abajo). Con una imagen no cuadrada, el contenido útil ocupa solo parte de esos 256×256.
- `upscale_and_threshold` y `paintPredictionPreview` estiran los 256×256 enteros al tamaño original, sin recortar el padding. La máscara queda deformada y desplazada. En AMG, el chequeo `h_out != lowres_h` devuelve error para toda imagen no cuadrada.
- Las cajas se envían como dos puntos con etiquetas 2 y 3, y el relleno con -1. En los exports de Transformers, las cajas suelen ir por un input propio y las etiquetas solo definen -1/0/1. Si es así, la caja se degrada a dos puntos sin significado (justo lo que MedSAM necesita). Hace falta comprobarlo con el export real.
- Arreglo: recortar el padding (`new_w/4 × new_h/4`) antes de reescalar. Verificar la firma de entradas del decoder. Añadir un smoke test con imagen no cuadrada.

### 12. Polígono desde máscara: se pierden huecos y componentes
- Gravedad: media. Certeza: confirmado.
- `src-tauri/src/inference/sam/conversion.rs:~72-100` (`largest_outer_contour`, descarta `BorderType::Hole`). `src-tauri/src/inference/ort_runner.rs:1291-1366` (`trace_contour`).
- SAM: solo se conserva el contorno exterior con más puntos. Los huecos (órganos con lumen, anillos) y las demás regiones desconectadas se pierden. Un contorno "más largo" tampoco es la región de mayor área.
- Los puntos son centros de píxel, no bordes: el polígono queda ~0.5 px por dentro. Con `dp_tolerance` 2.0 fijo en el front no se ajusta a la escala de la imagen.
- Inferencia YOLO-seg: Moore se detiene al volver al píxel inicial, lo que puede cortar el contorno en formas con salientes de 1 px. Toma el primer componente del escaneo, no el mayor, y no hay huecos. El umbral `epsilon = 0.002` está en coordenadas normalizadas.
- Arreglo: devolver todos los contornos o elegir por área. Soportar polígonos con agujeros, o avisar de la pérdida. Normalizar la tolerancia por tamaño de imagen.

### 13. Los comandos SAM síncronos bloquean el hilo principal (UI congelada), y AMG no se puede cancelar
- Gravedad: media. Certeza: confirmado (los `#[tauri::command] pub fn` sin `async` se ejecutan en el hilo principal en Tauri 2).
- `src-tauri/src/commands/sam_commands.rs:32`, `:70`, `:131`, `:248`.
- `sam_load_model`, `sam_encode_image` (ViT-B, segundos en CPU), `sam_predict` y `sam_auto_generate_masks` son síncronos. Mientras corren, la ventana no responde y los eventos `sam:amg_progress` no se pintan hasta el final.
- AMG hace hasta 1024 llamadas al decoder (32×32 en modo HQ) sin cancelación. Con el decoder oficial cada llamada genera máscaras de tamaño lowres, pero en `sam_predict` se pide el tamaño original completo (ver #16).
- Lo mismo vale para `start_batch_inference`, `run_single_inference` y `detect_model_metadata` (que lanza Python con `.output()`).
- Arreglo: `async fn` con `spawn_blocking`, o `#[tauri::command(async)]`. Añadir una bandera de cancelación para AMG.

### 14. Cada inferencia ONNX recarga y reoptimiza el modelo
- Gravedad: media. Certeza: confirmado.
- `src-tauri/src/inference/runner.rs:149` (`load_model` dentro de `start_onnx_native`) y `ort_runner.rs:22-27` (optimización nivel 3).
- No hay caché de sesión. Cada clic en "inferir imagen" lee el `.onnx`, optimiza el grafo y vuelve a cargar las ejecuciones GPU, en el hilo de la UI (ver #13). Para una sola imagen domina el tiempo total.
- Las sesiones no se liberan hasta que termina el hilo del job, lo que está bien. Pero varios jobs seguidos pueden acumular sesiones, cada una con `intra_threads = num_cpus`.
- Arreglo: caché de sesión por `model_id` con invalidación al borrar o actualizar el modelo. Cargar dentro del hilo del job.

### 15. Un `NaN` en las confianzas provoca pánico y deja el job colgado
- Gravedad: media. Certeza: confirmado el camino. Que el modelo emita `NaN` es poco frecuente (FP16 o cuantización).
- `src-tauri/src/inference/ort_runner.rs:988` y `:1474` (`partial_cmp(...).unwrap()`). El filtro de umbral `best_score < conf_threshold` es falso para `NaN`, así que el `NaN` pasa y llega al `sort_by`.
- Un pánico en el hilo de inferencia (`runner.rs:174`) deja sin emitir `inference:completed`. La UI queda en "ejecutando", `cancel_flags` conserva la entrada, y se pierden las anotaciones pendientes del buffer de 50.
- También hay accesos por índice sobre tensores externos sin comprobar longitud: `parse_yolov10` (`data[base + 5]`), `parse_yolov8` (`val()` con `dims[1..2]`) y `dims[0..2]` en general. Un modelo con otra forma de salida paniquea en vez de devolver error.
- Arreglo: `total_cmp` y filtrar no finitos. Validar `data.len() == prod(dims)` antes de indexar. Envolver el cuerpo del hilo para emitir siempre `completed`/`error` y limpiar la bandera.

### 16. SAM: la máscara se baja a 256 px de lado largo y se vuelve a subir al aceptar
- Gravedad: media. Certeza: confirmado.
- `src-tauri/src/inference/sam/postprocess.rs:~38-83`, `sam_commands.rs:~190-230` y `:~336-400`.
- El decoder oficial devuelve la máscara al tamaño original (en `sam_predict` es tamaño completo: por ejemplo 12 M floats × 3 en una imagen de 4000×3000, unos 150 MB por llamada). Luego se baja a 256 px y se vuelve a subir con bilinear al aceptar.
- En una imagen de 4000 px, cada píxel de la máscara cubre ~16 px del original. El borde queda en escalones o suavizado, y las estructuras finas (vasos, lesiones pequeñas) desaparecen. Es una pérdida de precisión del polígono final aunque SAM tuviera la máscara completa.
- Arreglo: para el modo refine, pedir el tamaño completo y convertir a polígono sin pasar por lowres. O subir lowres a 512-1024 y guardar logits en f16.

### 17. `multimask_output = false` no elige la mejor máscara
- Gravedad: media. Certeza: sospecha.
- `src-tauri/src/commands/sam_commands.rs:204-208`.
- Con `multimask_output == false` se toma siempre el índice 0 de las `M` máscaras del decoder. Si el export devuelve 3 (multimask fijo), el índice 0 es la máscara de "sub-parte", no la mejor. El flag no cambia nada en el decoder ONNX (`run_decoder` no lo recibe). El front siempre pide `multimaskOutput: true`, así que el defecto está latente.
- Arreglo: con `M > 1` y `multimask_output == false`, devolver la de mayor score.

### 18. Descarga de modelos SAM sin verificación de integridad
- Gravedad: media. Certeza: confirmado.
- `src-tauri/src/inference/sam/download.rs:~44-110` y `catalog.rs:~64-70`.
- No hay SHA-256 esperado en el catálogo. Las URLs apuntan a `resolve/main/...`, que es mutable (cambia si el repo se actualiza o se compromete). Solo se compara con `Content-Length`, y si el servidor no lo manda (chunked) no se detecta una descarga truncada.
- Los pesos se cargan en ONNX Runtime sin más comprobación. El catálogo marca `verified: true`, pero eso se refiere al smoke test una vez, no al archivo descargado.
- `sam_upload_app_model`/`add_model` copian cualquier archivo con la extensión que traiga, sin validar que sea ONNX, y no registran hash.
- Arreglo: fijar commit y SHA-256 en cada entrada del catálogo y verificar antes del `rename`. Guardar el hash en el índice.

### 19. Cajas recortadas al borde sin reducir el ancho/alto
- Gravedad: media. Certeza: confirmado.
- `src-tauri/src/inference/ort_runner.rs:658-661`, `:869-872`, `:925-928` (y `parse_multi_output` ~`:1166`).
- `x = ((cx - w/2)/isz).max(0.0)` pero `width = (w/isz).min(1.0)`. Si la caja sale por la izquierda o arriba, `x` se fuerza a 0 y el ancho no se reduce: la caja se corre hacia dentro y su borde derecho queda más allá de donde lo predijo el modelo. Por la derecha o abajo no se recorta nada, así que `x + width` puede pasar de 1.
- Es habitual con lesiones en los márgenes de radiografías.
- Arreglo: calcular `x1,y1,x2,y2`, recortar cada extremo a `[0,1]` y derivar ancho y alto.

### 20. Formatos de salida con supuestos silenciosos (RT-DETR/DETR, NMS en OBB)
- Gravedad: media. Certeza: sospecha. No ejecuté modelos reales.
- `src-tauri/src/inference/ort_runner.rs:493-546` (`detect_3d_format`), `:1158-1171` (`parse_multi_output`) y `:1473-1485` (NMS).
- RT-DETR de Ultralytics exporta `[1,300,4+nc]`. Aquí cae en "YOLOv8 no transpuesto" y las cajas se dividen por `isz`. Si el ONNX entrega `xywh` ya normalizado (0..1), quedan unas 640 veces más pequeñas. El hint `detr` va a `MultiOutput`, que trata `c0..c3 <= 1` como `[y1,x1,y2,x2]` (formato TF), cuando DETR/RT-DETR usan `cx,cy,w,h`.
- El NMS usa IoU de ejes alineados incluso para OBB, y es por clase. Con `iou=0.45` puede suprimir cajas rotadas que no se solapan realmente.
- `sample_needs_sigmoid` decide por las primeras 100 anclas si los scores son logits. Si todos caen en `[0,1]` por azar no se aplica sigmoide, y el umbral de confianza queda mal.
- Los modelos con salida FP16 se descartan con un `warn` y acaban en "Modelo no produjo salidas válidas".
- Arreglo: leer `task`, `imgsz` y `names` de la metadata de ONNX (Ultralytics los guarda). Añadir una rama explícita para RT-DETR y tests con formas reales. Fallar en vez de adivinar cuando la forma es ambigua.

### 21. Ruta Python (`.pt`): lagunas respecto a ONNX
- Gravedad: media. Certeza: confirmado.
- `src-tauri/src/inference/scripts.rs:~95-135` y `runner.rs:~509-527`, `:~463-484`.
- El script solo recorre `result.boxes`. Los modelos `obb` (resultado en `result.obb`) y `pose` (`result.keypoints`) devuelven cero predicciones sin error.
- `handle_python_event` descarta en silencio las predicciones cuyo nombre de clase no existe en el proyecto (no autocrea, a diferencia de ONNX) y no usa `class_mapping`. El `inference:result` informa `predictionsCount` menor sin explicar por qué.
- `cancel_inference` mata el proceso y lo saca del mapa, pero nadie hace `wait()`, y el hilo lector ya no emite `inference:completed`. Queda un proceso zombi y la UI depende de que el front resetee por su cuenta.
- El `script_dir` temporal se limpia con `ProjectDirs::from("com","tecmedhub","annotix")`, que puede no coincidir con `state.data_dir`.
- Arreglo: unificar la resolución de clases en una función común y soportar obb/pose. Emitir `completed` también al cancelar y hacer `wait()`.

### 22. La cola `predictions` no la alimenta nadie, y la métrica de estudio `assist.propose` es incorrecta
- Gravedad: media. Certeza: confirmado.
- `src/features/inference/services/inferenceService.ts:~120-140` y `src-tauri/src/store/inference.rs`. En el backend, `predictions.push` solo aparece en tests.
- `run_single_inference` solo lanza el trabajo y devuelve el `jobId`. Inmediatamente después consulta `get_predictions` (todavía no hay resultados, y el runner nunca escribe en `predictions`, sino directamente en `annotations`) y emite `assist.propose` con `n_proposals: 0` y una latencia que es solo la de arrancar el job.
- Los datos del modo estudio sobre propuestas asistidas quedan sin valor. Todo el flujo aceptar/rechazar/convertir (`accept_prediction`, `reject_prediction`, `convert_predictions`) opera sobre una cola que nunca se llena.
- Arreglo: emitir `assist.propose` al recibir `inference:result` con el recuento real. Decidir si el runner debe escribir en `predictions` (flujo de revisión) o retirar la cola.

---

## BAJA

### 23. Autocreación de clases y eventos de inferencia sin filtrar por job
- Gravedad: baja. Certeza: sospecha.
- `src-tauri/src/inference/runner.rs:681` y `src/features/inference/hooks/useInferenceRunner.ts:~38-60`.
- `new_id = pf.classes.len() as i64`. Si los ids de clase no son contiguos (clases borradas o importadas), puede coincidir con un id existente. `save_classes` reasigna índices, pero otras vías de importación no se comprobaron.
- Si el modelo trae menos nombres que clases detectadas, se crea una clase llamada "7" (el índice).
- El hook escucha `inference:progress/result/completed/error` sin comparar `jobId`. Un `completed` de un job anterior apaga `running` del actual, y los eventos de un lote de la galería aparecen como toasts del canvas. `InferenceProgressEvent` no lleva `projectId`.
- Arreglo: `next_id = max(id) + 1`. Filtrar por `jobId`.

### 24. Contrato de modelo: lectura completa del modelo bajo el cerrojo del proyecto, y hash nulo sin limitación
- Gravedad: baja. Certeza: sospecha (el bloqueo depende de la implementación de `with_project`).
- `src-tauri/src/contract/build.rs:~160-175` (`hash_modelo` usa `std::fs::read` de todo el archivo) y `:~330-345` (`build_model_contract` llama a `armar` dentro de `with_project`).
- El hash del modelo se calcula leyendo el archivo entero en memoria, mientras el cierre de `with_project` mantiene el estado del proyecto. Con modelos de cientos de MB o varios GB hay un pico de memoria y el proyecto queda bloqueado. Lo mismo ocurre con `integridad_auditoria`, que verifica toda la cadena.
- Si `best_model_path` no existe, `model_sha256` queda `None` sin añadir línea a `limitations`, contra la regla declarada del módulo ("si no hay dato, va null y una línea en limitations").
- Además el hash del contrato es SHA-256, mientras `store/inference.rs:~85` guarda `blake3` en `InferenceModelEntry.model_hash`. No hay vínculo verificable entre el modelo usado para inferir y el del contrato.
- Arreglo: hashear en streaming y fuera del cerrojo. Añadir la limitación. Unificar el algoritmo de hash.

### 25. Otros defectos menores en la gestión de modelos
- Gravedad: baja. Certeza: confirmado.
- `src-tauri/src/commands/inference_commands.rs:~55-70` y `~120-175`. `src-tauri/src/inference/runner.rs:150`.
- `detect_model_metadata` devuelve siempre `"task": "detect"` para ONNX, aunque la salida sea de segmentación, pose u OBB (la metadata `task` de Ultralytics no se lee). El usuario debe cambiarlo a mano. Si no lo hace, el parser ignora las máscaras sin avisar.
- `inspect_onnx` obtiene el `input_size` del modelo, pero `start_onnx_native` usa `config.input_size.unwrap_or(640)`. Un modelo con tamaño fijo distinto de 640 y sin `inputSize` guardado falla en `session.run`. Las entradas no cuadradas o con ejes dinámicos tampoco se contemplan. Todos los tensores se asumen NCHW f32 de 3 canales.
- `parse_names_metadata` cambia todas las `'` por `"`: un nombre de clase con apóstrofo hace fallar el parseo y se cae a `class_N` sin avisar.
- `extract_model_archive` extrae solo el nombre base (sin zip-slip), pero no limita el tamaño descomprimido y deja la carpeta temporal sin borrar.
- `upload_inference_model` lee el modelo completo en memoria para calcular blake3 (`store/inference.rs:~84`).
- Arreglo: leer `task`, `imgsz` y `names` de la metadata de ONNX. Hashear en streaming. Usar el tamaño del modelo como valor por defecto.

---

## Partes NO revisadas o solo vistas por encima
- `src/features/inference/components/*` (`ModelUploader`, `ClassMappingEditor`, `PreprocessEditor`, `InferencePanel`, `InferenceLogModal`, `PredictionsList`, `BatchInferenceProgress`) y `hooks/useInferenceModels.ts` y `usePredictions.ts`. Solo leí el hook de ejecución, el store y el servicio.
- `src/features/sam/components/` (`SamOverlay`, `SamFloatingPanel`, `SamSettingsSection`, `SamCatalogSection`). Solo revisé el flujo de refine y de AMG.
- `src/features/contract/` y `src/features/serve/` (front). No los abrí.
- `contract/muestras.rs`, `contract/mod.rs`, `contract/tests.rs` y el resto de `readiness.rs` (bootstrap de IC, remuestreo por sujetos). Solo vi `build.rs` y el principio de `readiness.rs`.
- `inference/sam/smoke_tests.rs` y los tests de `ort_runner`. No verifiqué qué cubren.
- `serve/web_ui.rs` (HTML embebido del cliente remoto): posible XSS con nombres de imagen o clase. No lo revisé.
- La ruta de las lecturas de `store::io::leer_ruta` y `abrir_imagen` en cuanto a cifrado, `store/safe_path.rs` y `state.get_image_file_path`. Las asumí según sus comentarios.
- Las features de compilación de EP GPU (`cuda`, `tensorrt`, `directml`, `coreml`): comportamiento real del fallback a CPU, y el uso del crate `ort` en cuanto a liberación de memoria de sesiones y de `IoBinding`.
- Casos de SAM2 y de encoders con formas de embedding distintas de `[1,256,64,64]` (la constante está fija en `decoder.rs`).
- Interacción con el canvas (ya auditado): refresco tras `db:images-changed` con anotaciones editadas mientras corre un lote.
