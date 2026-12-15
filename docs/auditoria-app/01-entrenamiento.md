# Auditoría 01 — Sistema de entrenamiento (solo lectura)

Rutas relativas a /home/nick/Escritorio/Proyectos/Annotix. "RS" = src-tauri/src.
Contexto leído: docs/auditoria-validez-experimental.md (A1 y A4 resueltos; A2 resuelto con `group_key`; A3 OBB y el recorte de bbox siguen presentes, ver hallazgos 9 y 24).

---

## ALTA

### 1. El front manda una `task` equivocada para 11 tipos de proyecto (catálogo duplicado y divergente)
- Gravedad: alta. Certeza: confirmado.
- `src/features/training/utils/modelMapping.ts:2` vs `RS/training/backends.rs:4`; se usa en `src/features/training/hooks/useTrainingRequest.ts:224`.
- `projectTypeToTask` del front devuelve `detect` por defecto para `multi-label-classification`, `landmarks` y todos los tipos `timeseries-*`/`anomaly-detection`/`pattern-recognition`/`event-detection`/`clustering`/`imputation`. Rust sí los mapea (`multi_classify`, `landmarks`, `ts_*`). El backend se elige bien (la lista sale de Rust por `project_type`) pero la `task` del `TrainingRequest` va como `detect`. Consecuencias: en multi-etiqueta `scripts.rs:3297/3645` (`req.task == "multi_classify"`) da False y se entrena en una sola etiqueta con la primera anotación; en series temporales `prepare_timeseries_arrays` cae en la rama `_` (clase del centro de la ventana) aunque el proyecto sea de pronóstico/regresión/segmentación, y no se calcula el horizonte. Las métricas salen de otra tarea sin aviso. Además `instance-segmentation`/`polygon`/`mask` colapsan a `segment` en el front y a `instance_segment`/`segment` en Rust.
- Arreglo: que Rust derive la tarea de `project.project_type` (`project_type_to_task`) en `start_training_v2`/paquete/nube e ignore la del cliente, y borrar el mapa del front (o exponerlo por comando); añadir test de paridad.

### 2. Colisión de nombres de archivo en todos los preparadores de dataset (imágenes y etiquetas se pisan)
- Gravedad: alta. Certeza: confirmado (mecanismo); frecuencia depende del corpus.
- `RS/training/dataset.rs:933,941,974,1339,1483,1619,2046,2250,2385`; origen en `RS/store/images.rs:452,567` (`name` = nombre original, no único; el único es `file`).
- Todos escriben `images/{split}/{image.name}` y `labels|masks/…/{replace_ext(name)}`. Dos imágenes con el mismo nombre original (típico en biomédico: `IM0001.png` de dos pacientes, `slice_001.png` de dos estudios) o con mismo stem y distinta extensión (`a.png` y `a.jpg` → mismo `a.txt`) caen en el mismo split con probabilidad alta: una imagen se pierde y su etiqueta/máscara se aplica a otra. En smp, además, `SegDataset` usa máscara de ceros si no existe el PNG (scripts.rs ~2494). El informe de reparto sigue contando ambas.
- Arreglo: nombrar en el dataset con `file` (que ya lleva uuid) o `{idx}_{name}` y usar el mismo nombre en la etiqueta; avisar si hay duplicados.

### 3. El poller de nube escribe `project.json` por fuera del caché (`io::read/write_project`): actualizaciones perdidas y estado que revierte
- Gravedad: alta. Certeza: confirmado.
- `RS/training/cloud/mod.rs:371,528,538,555` (`update_job_status/progress/model` y el bloque de métricas).
- El resto del backend usa `with_project_mut` (caché + flush). Aquí un hilo de 30 s lee el archivo, modifica y reescribe sin pasar por el caché. El caché de `AppState` no se invalida por mtime (`store/state.rs`): la UI (`get_training_job`/`list_training_jobs` leen del caché) nunca ve `completed`/`best_model_path`/progreso, y el siguiente `with_project_mut` de cualquier cosa (anotar una imagen) vuelca la copia vieja y borra lo escrito por el hilo: el job vuelve a "running" sin modelo. Inversamente, el read-modify-write del hilo puede pisar anotaciones recién hechas si se cruza con un flush.
- Arreglo: usar `update_job_in_project`-equivalente (`with_project_mut`) también en la nube.

### 4. No existe forma de cancelar un entrenamiento en la nube (se sigue facturando)
- Gravedad: alta. Certeza: confirmado.
- `RS/commands/training_commands.rs:277` (`cancel_training` solo llama a `manager.cancel_training` local) y `RS/training/cloud/mod.rs:189` (`cancel_cloud_training`, `#[allow(dead_code)]`, sin ningún llamador).
- Para un job de nube `TrainingProcessManager::cancel_training` devuelve `Err("No se encontró proceso…")` y el comando termina en error sin tocar nada; `cancel_job` del proveedor solo se invoca si alguien marca `cancelled`, y nadie lo hace. `delete_training_job` tampoco lo cancela. El job sigue ejecutándose y facturando en Kaggle/Vertex/etc.
- Arreglo: en `cancel_training` consultar `CloudTrainingManager::is_cloud_job` y llamar a `cancel_cloud_training`; que el poller no espere 30 s para reaccionar.

### 5. En nube y paquete descargable, los hiperparámetros YOLO de la UI se descartan (constantes fijas)
- Gravedad: alta. Certeza: confirmado.
- `RS/training/scripts.rs:1773-1830` (`yolo_config_from_request`; usado en `generate_train_script_for_backend:1864`, que consumen `package.rs` y la ruta cloud).
- Fija `cos_lr:false, warmup_*, momentum 0.937, weight_decay 0.0005, nbs 64, box/cls/dfl, close_mosaic 10, max_det 300, multi_scale 0, rect false, cache false, single_cls false, pretrained true, freeze None`, ignorando `backendParams`. La ruta local sí los lee (`commands/training_commands.rs:1003 convert_request_to_yolo_config`). Dos traductores `TrainingRequest→TrainingConfig` duplicados y divergentes: el mismo preset entrenado local y en la nube da modelos distintos, y `freeze`/`single_cls`/`pretrained=false` no se respetan.
- Arreglo: una sola función (la de scripts.rs) leyendo `backendParams`, y que el comando la reutilice.

### 6. Doble augmentación en el camino YOLO local (la offline ya materializada se vuelve a aplicar online)
- Gravedad: alta. Certeza: confirmado por lectura del flujo.
- `RS/commands/training_commands.rs:897` (convierte y llama a `manager.start_training`) → `RS/training/runner.rs:149-174` (`prepare_dataset` materializa augmentación de `project.augmentation` en train, y luego `scripts::generate_train_script(&config, …)` sin `apagar_ejes_materializados`). Esa función solo se aplica en `generate_train_script_for_backend` (scripts.rs:1864), que el camino local de YOLO no usa.
- Con augmentación offline activa, ultralytics vuelve a aplicar fliplr/flipud/hsv/degrees/etc. sobre variantes ya volteadas: justo lo que el comentario de `apagar_ejes_materializados` dice evitar ("un volteo p=0.5 sobre variantes ya volteadas deshace la mitad"). Afecta al backend más usado.
- Arreglo: pasar por `generate_train_script_for_backend` también en local (o aplicar `apagar_ejes_materializados(prepared)` antes de generar).

### 7. Jobs que se quedan en "pending" para siempre si falla la preparación, y nunca se recuperan
- Gravedad: alta. Certeza: confirmado.
- Creación: `RS/commands/training_commands.rs:238-262, 795-960` (push con `status:"pending"`); fallos con `?` sin marcar: `runner.rs:149 (prepare_dataset)`, `:342 (prepare_dataset_for_backend)`, `:157/:356 (scripts)`, `:213/:407 (spawn)`, y en nube `training_commands.rs:861-870` (sin imágenes anotadas), `package::generate_training_package`, `start_cloud_training`. Solo algunos caminos escriben `failed`.
- Recuperación al arrancar: `RS/training/migrate.rs:354` solo convierte `training`→`failed`; ni `pending` ni los de nube (`running`/`queued`/`succeeded`) se tocan. Resultado: jobs zombi "pending" (la UI los pinta amarillos para siempre) y, en nube, un job "running" cuyo poller murió con la app.
- Arreglo: marcar `failed` con el mensaje en todo error de `start_*` (guard con `Drop` o wrapper) y ampliar `mark_orphan_training_jobs` a `pending`/`running`/`queued`.

### 8. Una semilla de reparto declarada por el usuario produce un barajado casi determinista, no aleatorio
- Gravedad: alta (corrompe la validez del split cuando se usa la semilla de la política). Certeza: confirmado (análisis aritmético).
- `RS/training/dataset.rs:564-566`: `j = (seed*i + 7) % (i+1)`.
- Con `seed*i` sin desbordar, `seed*i ≡ -seed (mod i+1)`, luego `j = (7-seed) mod (i+1)`: independiente de `i` salvo por el módulo. Para la semilla 42 y n=100, `swap(i, i-34)` para todo i≥35: una permutación fija y estructurada, que deja las últimas imágenes importadas como val/test. Las semillas derivadas del id (≈2^60, desbordan) sí parecen mezclar, por eso no se nota por defecto; la UI (`SplitPolicyPanel`) deja escribir 1, 42, 123… El comentario del código dice que se conserva "por compatibilidad", pero es un barajado no válido.
- Arreglo: Fisher-Yates con un PRNG real (splitmix64/xorshift) sembrado con `seed`; versionar el algoritmo en el informe para no romper repartos viejos silenciosamente.

---

## MEDIA

### 9. El entrenamiento OBB sigue perdiendo la rotación (A3 de la auditoría previa, no resuelto)
- Gravedad: media. Certeza: confirmado.
- `RS/training/dataset.rs:1053-1078` (`("obb","obb")` → `obb_to_aabbox` → 5 campos). Además, una anotación `bbox` en un proyecto `obb` cae en la rama genérica (5 campos) y mezcla formatos.
- YOLO-OBB espera 8 coordenadas normalizadas (4 vértices) tras la clase; con 5 campos ultralytics descarta o malinterpreta las líneas y la caja alineada es mayor que la rotada.
- Arreglo: emitir los 4 vértices rotados, normalizados y recortados, y cargar `-obb` ya existente.

### 10. Al cambiar de backend la UI conserva `batchSize=-1`, épocas 100, imagen 640 (los defaults por backend no se aplican)
- Gravedad: media. Certeza: confirmado (valor y flujo); efecto en runtime inferido de `batch_size={batch}` en scripts.
- `src/features/training/hooks/useTrainingRequest.ts:235,~296 changeBackend` (solo cambia `lr`); `src/features/training/utils/presets.ts:374 BACKEND_DEFAULTS` está declarado y no se usa en ningún sitio.
- `-1` (AutoBatch) solo existe en ultralytics. En timm/smp/HF/rf-detr/tsai/pyod/pypots (`scripts.rs:832,1052,1265,2517,3089,3439,4020…`) se interpola tal cual → `DataLoader(batch_size=-1)` lanza `ValueError` o `per_device_train_batch_size=-1`. Solo `cellpose` hace `.max(1)` (scripts.rs:2965). El `imageSize` 640 tampoco respeta el mínimo/ideal de cada backend (`hf_pose` 256, timm 224).
- Arreglo: aplicar `BACKEND_DEFAULTS` en `changeBackend`, y validar `batch_size>=1` en Rust para los backends no ultralytics.

### 11. Backend sklearn: ignora `test_split`, semilla fija 42, partición por filas sin agrupar (fuga entre pacientes) y CV sobre todo el dataset
- Gravedad: media. Certeza: confirmado.
- `RS/training/scripts.rs:5236` (`train_test_split(..., test_size=val_split, random_state=42, stratify=…)`), `5091` (solo usa `val_split`), `dataset.rs:1891 prepare_tabular_dataset` (no reparte ni usa `SplitPolicy`).
- No hay conjunto de test (el UI lo ofrece y `testMetrics` nunca se llena), el `random_state` no sigue la semilla de la política, y con CSV biomédicos con varias filas por paciente se mezclan pacientes entre train y val. `cross_val_score` no está en `try` y falla (ValueError) si alguna clase tiene <5 miembros, abortando antes de guardar el modelo. El CV usa X completo (incluye val), así que `cvAccuracy` no es independiente de la partición.
- Arreglo: hacer el reparto en Rust (con `split_plan`/columna de sujeto) y escribir `train.csv/val.csv/test.csv`; envolver CV en `try`.

### 12. Inyección y rotura por interpolar texto sin escapar en scripts Python (columnas CSV, ids de modelo, device, formato de exportación)
- Gravedad: media (local, pero los valores vienen de CSV importados, proyectos P2P o del IPC). Certeza: confirmado (código); explotabilidad sospecha.
- `RS/training/scripts.rs:5160-5161` (`target_column = "{target_column}"`, `json.loads('{feature_columns_json}')`), `:45 "{model_name}"/"{optimizer}"`, `:517 format_device`, `:375 generate_export_script` (`format="{format}"`, `r"{model_path}"`), `:420 python_cargar_pesos` (`r"{ruta}"`), `hf_load_from`.
- Un nombre de columna con comilla simple o doble (`Crohn's`, `"Edad"`) hace que el script no compile; con una cabecera de CSV maliciosa se ejecuta código arbitrario. `export_trained_model(model_path, format)` (`commands/training_commands.rs:474`) es un comando IPC que pasa `format` a `python -c` sin validar. `base_model_path` termina en `torch.load(weights_only=False)` (ejecución de pickle) y puede venir del `best_model_path` de un proyecto sincronizado.
- Arreglo: un único helper `py_str()` que serialice con `serde_json::to_string` (JSON es literal Python válido para str) y lista blanca para `format`/`optimizer`/`device`; `weights_only=True` donde se pueda.

### 13. Los eventos `error` de los scripts se tragan y la causa del fallo no se guarda
- Gravedad: media. Certeza: confirmado.
- `RS/training/runner.rs:948` (`_ => false` en `handle_event`; la línea con marcador no se vuelca al log), emisores en `scripts.rs:5002 (stumpy)` y `:5166 (sklearn)` ("Columna objetivo no encontrada…"). Tras `sys.exit(1)`, el runner emite `training:error` con stderr vacío.
- Además `update_job_in_project` en el fallo (`runner.rs:1098`) solo pone `failed`: el traceback (stderr) no se persiste en `job.logs` (que solo recoge stdout), así que si la UI no estaba abierta o se reinicia la app la causa se pierde. `error_msg` es todo stderr sin acotar (barras tqdm con `\r`).
- Arreglo: tratar `type:"error"` como fallo con mensaje; guardar las últimas N líneas de stderr en el job.

### 14. `data.yaml` con nombres de clase sin comillas (y nombres usados como directorios)
- Gravedad: media. Certeza: confirmado (código); frecuencia depende de los nombres.
- `RS/training/dataset.rs:1017` (`format!("  {}: {}", i, cls.name)`) y `:986 path:` sin comillas; `copy_classification_image`/`prepare_classification_dataset` (`:892-985`) y `classes.txt` crean `output/split/{cls.name}`.
- Un nombre con `:`, `#`, `[`, empezando por `-`/`*`, o `yes/no/on/off/true/null/1` produce YAML inválido o tipado (bool/int) y ultralytics falla o mapea mal; una clase con `/` o `..` crea subcarpetas o sale del directorio; en Windows `:`/`?` son inválidos. Dos clases que difieren solo en mayúsculas colisionan en FS insensibles.
- Arreglo: escribir `names` con `serde_yaml`/comillas JSON y sanear nombres de carpeta (usar índice + slug).

### 15. Series temporales: pánicos por índices, ceros que sustituyen datos y `val`=`train` silencioso
- Gravedad: media. Certeza: confirmado (código); pánico depende de datos importados inconsistentes.
- `RS/training/dataset.rs:2535,2543` (`unwrap_or(0.0)`: NaN/null/texto → 0.0, sin aviso, en señales fisiológicas con huecos), `:2581` (`clase_por_paso[i]` con `i` calculado sobre `timestamps`, cuya longitud no se compara con `values`), `:2598` (`clase_por_paso[desde..=hasta]` entra en pánico si `desde>hasta` tras el `min(pasos-1)`), `:2699` (`n_canales` de la primera serie; las demás con menos canales dan `index out of bounds` en `:2790+`), `:2906` (si no hay ventanas de val se declara `x_val=x_train`: las métricas "val" y el early stopping miden el train).
- Un pánico en el hilo del comando deja el job en `pending` (hallazgo 7). Además el reparto de series es por tramos temporales de cada serie, nunca por sujeto: dos series del mismo paciente aportan train y test (el `SplitPolicy.unit=subject` se ignora aquí y solo se usa para el IC).
- Arreglo: validar longitudes/canales al leer (error claro), usar NaN→interpolación o descartar y avisar, marcar en el informe cuando val==train, y agrupar tramos por sujeto.

### 16. Métricas inconsistentes y recortadas: mIoU de val incluye fondo, el de test no; `dice` y claves ricas se descartan
- Gravedad: media. Certeza: confirmado.
- smp: `RS/training/scripts.rs:2583` (`valid_classes = total_pixels > 0` incluye la clase 0) selecciona `best.pth`; el test (`:2668 _clases.discard(0)`; también hf_seg `:3230`) excluye el fondo, y ambos se rotulan `meanIoU`. Un modelo que acierta el fondo parece mejor en val que en test. Además la clase presente solo en la predicción no entra a `valid_classes` en val (falsos positivos sobre clases ausentes no penalizan).
- `RS/training/runner.rs:985 parse_metrics` proyecta a una struct fija: el `dice` de test de smp (`scripts.rs:2700`), `cvAccuracy`/`confusionMatrix`/`classificationReport`/`featureImportances` de sklearn, `valMAE` etc. se pierden en el evento `completed` (quedan solo en metrics.json).
- Arreglo: excluir (o incluir) el fondo igual en val y test y etiquetarlo (`mIoU_fg`); conservar el JSON crudo de métricas en `job.metrics`.

### 17. La evaluación por muestra de test en ultralytics es incorrecta para segmentación/OBB y frágil con rutas
- Gravedad: media. Certeza: confirmado (código).
- `RS/training/scripts.rs:2103` (`_p[1:5]` toma los 4 primeros números tras la clase como caja: en etiquetas de segmentación son los primeros vértices del polígono → GT falso), `:2076` (`_img_dir.replace(os.sep+"images"+os.sep, os.sep+"labels"+os.sep)` reemplaza todas las apariciones: si la carpeta del proyecto contiene `/images/` el directorio de etiquetas no existe, GT vacío y toda predicción cuenta como FP), y `_pred.boxes` es None en modelos OBB (todo FN). Alimenta `test_predictions.csv` y los IC del contrato.
- Arreglo: usar `_pred.masks`/`.obb` según tarea y reemplazar solo el último segmento (`os.path.join(os.path.dirname(os.path.dirname(...)),"labels",...)`).

### 18. Credenciales de nube en claro en `config.json` y devueltas íntegras al front
- Gravedad: media. Certeza: confirmado.
- `RS/store/config.rs:214` (`std::fs::write` sin permisos ni atomicidad: 0644 en Linux, y un corte deja el JSON truncado → `unwrap_or_default` pierde TODA la configuración), `RS/commands/training_commands.rs:1104` (`get_cloud_providers_config` devuelve `api_key`/`token`/`api_token` al webview), `:1112 save…`. Las claves Kaggle/HF/Lightning/Saturn y la ruta del service account GCP quedan en disco legibles por otros usuarios.
- Arreglo: keyring del SO (o al menos 0600 + escritura atómica .tmp→rename) y enmascarar en `get_cloud_providers_config`.

### 19. Comandos Tauri síncronos largos bloquean el hilo principal (la app se congela)
- Gravedad: media. Certeza: confirmado (firma síncrona); efecto según semántica documentada de Tauri.
- `RS/commands/training_commands.rs:627 install_backend_packages` (pip de torch, minutos), `:968 generate_training_package` (copia y zip del dataset), `:474 export_trained_model` (`python -c`), `:1158 validate_cloud_credentials` (hace `join` sobre un hilo), `:1217 download_cloud_model`. Un `#[tauri::command] pub fn` no `async` corre en el hilo principal, y los eventos de progreso `training:env-setup-progress` pertenecen a la misma ventana congelada.
- Arreglo: `async` + `spawn_blocking` (o `#[tauri::command(async)]`).

### 20. Cancelación incompleta y con carreras
- Gravedad: media. Certeza: confirmado (código); orfandad de hijos sospecha.
- `RS/training/runner.rs:567-577` y `commands/training_commands.rs:277-298`: `child.kill()` solo mata el PID raíz (sin grupo de procesos/`taskkill /T`); los workers de DataLoader y los procesos DDP quedan huérfanos, sobre todo en Windows. El `Child` se descarta sin `wait()` (zombi en Unix). El comando escribe `cancelled` después de matar, pero el monitor sigue drenando stdout y `handle_event("completed")` (`runner.rs:~880`) pone `completed` incondicionalmente, aunque el job ya sea `cancelled`; no hay guard de estado. Si el hilo monitor ya retiró el proceso (terminó justo en ese instante) la cancelación devuelve Err.
- `RS/lib.rs:582`: al cerrar la app (`RunEvent::Exit`) no se matan los entrenamientos; siguen vivos sin monitor y al reiniciar se marcan `failed` aunque terminen bien.
- Arreglo: grupo de procesos (`process_group(0)` + `killpg`, Windows Job Object), `wait()` tras `kill`, guard `if job.status=="training"` en `completed`, y matar hijos al salir.

### 21. `delete_training_job` borra recursivamente el `dataset_dir` que dice `project.json` (ruta no validada)
- Gravedad: media. Certeza: sospecha (requiere `project.json` ajeno: P2P/importado).
- `RS/commands/training_commands.rs:~450-465` (`remove_dir_all(dataset_dir)` con la cadena guardada en el job). Un proyecto sincronizado/importado con `datasetDir:"/home/usuario"` borra esa carpeta al eliminar el job. Misma confianza ciega en `result_dir`/`best_model_path` (`download_trained_model` copia cualquier `src`).
- Arreglo: exigir `dataset_dir.starts_with(project_dir/training)` tras canonicalizar.

### 22. Nube: descarga fallida deja estado inconsistente; polling sin tope; estados desconocidos para la UI
- Gravedad: media. Certeza: confirmado.
- `RS/training/cloud/mod.rs:~420-470`: en `Succeeded` primero se escribe `status="succeeded"` (`update_job_progress` con `state_str`), y si `download_model` falla solo se emite un log: el job queda `succeeded` sin modelo y además se emite `training:completed`. En errores de `poll_status` el bucle reintenta para siempre (sin contador ni `max_runtime_seconds` local). Los estados `queued/running/succeeded` que se guardan no existen en `TrainingJobCard.tsx` (`STATUS_COLORS` solo conoce pending/training/completed/failed/cancelled), ni en `canExportReport`. `download_cloud_model` (`training_commands.rs:1217`) para Kaggle/HF/Lightning/Saturn solo devuelve la URL sin descargar y ignora `output_path`. `Failed` no se persiste si el job se cierra entre medias.
- Arreglo: normalizar a los estados del dominio, marcar `failed` si la descarga falla, límite de reintentos/tiempo.

---

## BAJA

### 23. `sanear_no_finitos` reemplaza `NaN`/`Infinity` también dentro de cadenas
- Gravedad: baja. Certeza: confirmado.
- `RS/training/runner.rs:728`. Una ruta/nombre de clase que contenga `NaN` o `Infinity` (p. ej. `.../NaNog/...`) queda corrompida en el segundo intento de parseo del evento (`bestModelPath` en `null`).
- Arreglo: parsear con `json.dumps(allow_nan=False)` + `default` en Python, o sanear solo fuera de comillas.

### 24. Etiquetas: bbox sin recorte a [0,1] (documentado, no corregido), clasificación por "primera anotación", imágenes ausentes se omiten sin contarlas
- Gravedad: baja. Certeza: confirmado.
- `RS/utils/converters.rs:2` y `RS/training/dataset.rs:1030-1050,1085` (centro/ancho fuera de rango; ultralytics descarta la caja con warning), `:954-968` y `:2400` (imagen con varias clases en clasificación → clase de la primera anotación según orden de inserción, sin aviso), `:927-931,972-979,2380` (imagen ausente: `warn` y `Ok`, pero el `SplitReport` ya la contó en train/val/test).
- Arreglo: recortar cajas; avisar de imágenes multi-clase en clasificación simple; descontar las omitidas del informe.

### 25. Descarga de micromamba sin verificación; Kaggle sube el dataset entero en memoria y no lo limpia
- Gravedad: baja. Certeza: confirmado.
- `RS/training/micromamba.rs:82-100` (descarga `…/latest` sin comprobar estado HTTP ni checksum y se ejecuta; un 404/HTML se guarda como tarball), `RS/training/cloud/kaggle.rs:51` (`std::fs::read` del zip completo: OOM con datasets de varios GB) y `kaggle.rs:~140-230` (el dataset privado con imágenes clínicas queda en la cuenta Kaggle tras el job y si falla el push del kernel no se borra).
- Arreglo: `error_for_status` + hash fijado; subida por streaming; borrar el dataset temporal al terminar o fallar (y avisar al usuario de la retención).

---

## Partes NO revisadas (o solo de pasada)
- Los generadores de scripts por backend más allá de smp y sklearn, y del YOLO base: rf_detr, hf_detection/instance/pose, hf_segmentation, cellpose, timm, hf_classification, tsai, pytorch_forecasting, pyod, tslearn, pypots, stumpy (solo grep de lotes, métricas y semillas). Tampoco verifiqué si fijan `torch.manual_seed` (grep: no hay ninguna en scripts.rs; los entrenamientos de smp/timm/tsai no son reproducibles, y la semilla de la política solo afecta al reparto).
- `training/cloud/{colab,vertex_custom,lightning,saturn,huggingface,gcs,gcp_auth,script}.rs`: solo cabeceras de auth, logs y la estructura del poller.
- `training/contract.rs`, `contract_tests.rs`, `smoke_tests.rs`, `test_fixtures.rs`, `notebook.rs` (generación de notebooks), `biomed_presets.rs`, `catalog.rs`, `gpu.rs`, `npy.rs`, `study_hooks.rs`, `python_env.rs` (instalación de paquetes/venv).
- `prepare_coco_dataset`, `prepare_coco_instance_dataset`, `prepare_coco_keypoints_dataset`, `prepare_instance_mask_dataset` y `prepare_timeseries_long_csv` (solo se comprobó el nombre de archivo y el reparto); conversión de coordenadas COCO/keypoints no verificada.
- `augment::plan` (materialización) y la interacción tiling↔etiquetas.
- Front: `AugmentationPanel`, `TrainingPanel` completo, `BiomedPresets`, `observationRules.ts`, `trainingReportService.ts` (informe PDF), gráficos; solo se revisaron `useTrainingRequest`, `useTrainingProgress`, `useGlobalTrainingStatus`, `modelMapping`, `TrainingJobCard` y tipos.
- `commands/training_commands.rs` líneas 1-225 (catálogo YOLO) y `resume_training` más allá de la lectura del runner.
