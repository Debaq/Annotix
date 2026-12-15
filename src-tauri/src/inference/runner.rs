use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tauri::{AppHandle, Emitter};

use super::scripts;
use super::{InferenceConfig, InferenceProgressEvent};
use crate::store::project_file::AnnotationEntry;
use crate::store::AppState;

/// Descripción de un job de inferencia, común a los dos backends (ONNX nativo
/// y Python). Se arma una vez en `start_inference` y se pasa entero.
struct InferenceJob<'a> {
    job_id: &'a str,
    model_path: &'a str,
    model_info: &'a crate::store::project_file::InferenceModelEntry,
    image_paths: &'a [(String, String)],
    config: &'a InferenceConfig,
    model_id: &'a str,
    project_id: &'a str,
}

/// Gestor de procesos de inferencia activos
pub struct InferenceProcessManager {
    /// Procesos Python activos (para .pt)
    processes: Arc<Mutex<HashMap<String, Child>>>,
    /// Flags de cancelación para jobs nativos (ONNX)
    cancel_flags: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
}

impl InferenceProcessManager {
    pub fn new() -> Self {
        Self {
            processes: Arc::new(Mutex::new(HashMap::new())),
            cancel_flags: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Ejecuta inferencia batch sobre varias imágenes
    pub fn start_inference(
        &self,
        state: &AppState,
        app: &AppHandle,
        project_id: &str,
        model_id: &str,
        image_ids: &[String],
        mut config: InferenceConfig,
    ) -> Result<String, String> {
        let job_id = uuid::Uuid::new_v4().to_string();

        // Obtener info del modelo
        let model_info = state.with_project(project_id, |pf| {
            pf.inference_models
                .iter()
                .find(|m| m.id == model_id)
                .cloned()
        })?;

        let model_info = model_info.ok_or("Modelo de inferencia no encontrado")?;

        // Si no viene preprocess en config, leer de metadata.preprocess del modelo
        if config.preprocess.is_none() {
            if let Some(meta) = &model_info.metadata {
                if let Some(pre) = meta.get("preprocess") {
                    if let Ok(pc) = serde_json::from_value::<super::PreprocessConfig>(pre.clone()) {
                        config.preprocess = Some(pc);
                    }
                }
            }
        }

        // La ruta ONNX nativa no aplica CLAHE ni el recorte de fondo de ojo. Un
        // modelo entrenado con ellos da resultados degradados sobre la imagen
        // cruda, y antes eso solo dejaba una línea en el log: el usuario veía
        // detecciones peores sin saber por qué. Mejor no ejecutar.
        if model_info.format == "onnx" {
            if let Some(ref p) = config.preprocess {
                if p.clahe || p.fundus_crop {
                    return Err(
                        "Este modelo se entrenó con preprocesado (CLAHE o recorte de fondo de ojo) \
                         y la inferencia ONNX no lo aplica todavía. Usa la versión .pt del modelo, \
                         que sí lo aplica."
                            .to_string(),
                    );
                }
            }
        }

        // Obtener ruta del modelo
        let model_path = state.get_model_file_path(project_id, model_id)?;

        // Obtener rutas de imágenes
        let images_dir = state.project_images_dir(project_id)?;
        let image_paths: Vec<(String, String)> = state.with_project(project_id, |pf| {
            let index: std::collections::HashMap<&str, &str> = pf
                .images
                .iter()
                .map(|i| (i.id.as_str(), i.file.as_str()))
                .collect();
            image_ids
                .iter()
                .filter_map(|id| {
                    index.get(id.as_str()).map(|file| {
                        (
                            id.clone(),
                            images_dir.join(file).to_string_lossy().to_string(),
                        )
                    })
                })
                .collect()
        })?;

        if image_paths.is_empty() {
            return Err("No se encontraron imágenes válidas para inferencia".to_string());
        }

        let job = InferenceJob {
            job_id: &job_id,
            model_path: &model_path,
            model_info: &model_info,
            image_paths: &image_paths,
            config: &config,
            model_id,
            project_id,
        };

        match model_info.format.as_str() {
            "onnx" => self.start_onnx_native(app, job),
            "pt" => self.start_python_inference(state, app, job),
            _ => Err(format!("Formato no soportado: {}", model_info.format)),
        }?;

        Ok(job_id)
    }

    /// Inferencia ONNX nativa con el crate `ort`
    fn start_onnx_native(&self, app: &AppHandle, job: InferenceJob<'_>) -> Result<(), String> {
        let InferenceJob {
            job_id,
            model_path,
            model_info,
            image_paths,
            config,
            model_id,
            project_id,
        } = job;
        let class_names = model_info.class_names.as_slice();
        let task = model_info.task.as_str();
        let output_format = model_info.output_format.as_deref();

        // Cargar modelo (validar antes de lanzar el thread)
        let mut session = super::ort_runner::load_model(model_path)?;
        // Un modelo con tamaño fijo solo acepta ese tamaño: manda sobre la
        // configuración. Con ejes dinámicos se usa la configuración o 640.
        let input_size = match (super::ort_runner::tamano_entrada(&session), config.input_size) {
            (Some(fijo), Some(pedido)) if fijo != pedido => {
                log::warn!(
                    "[ONNX] El modelo exige entrada {fijo}x{fijo}; se ignora inputSize={pedido}"
                );
                fijo
            }
            (Some(fijo), _) => fijo,
            (None, pedido) => pedido.unwrap_or(640),
        };
        let clasificacion = task == "classify";
        let num_classes = class_names.len();

        // Flag de cancelación
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut flags = self.cancel_flags.lock().map_err(|e| e.to_string())?;
            flags.insert(job_id.to_string(), cancel.clone());
        }

        let app_clone = app.clone();
        let mut study_latencies =
            super::StudyLatencies::new("onnx", std::path::PathBuf::from(model_path));
        let job_id_owned = job_id.to_string();
        let class_names_owned: Vec<String> = class_names.to_vec();
        let image_paths_owned: Vec<(String, String)> = image_paths.to_vec();
        let conf_threshold = config.confidence_threshold;
        let iou_threshold = config.iou_threshold;
        let project_id_owned = project_id.to_string();
        let cancel_flags = self.cancel_flags.clone();
        let task_owned = task.to_string();
        let output_format_owned = output_format.map(|s| s.to_string());
        let model_id_owned = model_id.to_string();

        std::thread::spawn(move || {
            let total = image_paths_owned.len();

            // Batch de anotaciones para evitar reescribir project.json 1 vez por imagen.
            // Con miles de imágenes, el archivo crece y rewrite atómico se vuelve
            // O(N²) en IO. Flush cada FLUSH_EVERY o al terminar.
            const FLUSH_EVERY: usize = 50;
            let mut pending: Vec<(String, Vec<AnnotationEntry>)> = Vec::with_capacity(FLUSH_EVERY);

            // Pipeline: thread productor preprocesa imagen N+1 mientras el consumidor
            // corre session.run sobre N. Canal bounded=2 evita acumulación.
            type PreprocItem = (
                usize,
                String,
                Result<(Vec<f32>, super::ort_runner::Encuadre), String>,
            );
            let (tx, rx) = std::sync::mpsc::sync_channel::<PreprocItem>(2);
            let producer_cancel = cancel.clone();
            let producer_paths = image_paths_owned.clone();
            std::thread::spawn(move || {
                for (idx, (image_id, image_path)) in producer_paths.iter().enumerate() {
                    if producer_cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let data =
                        super::ort_runner::preprocess_image(image_path, input_size, clasificacion);
                    if tx.send((idx, image_id.clone(), data)).is_err()
                    {
                        break;
                    }
                }
            });

            while let Ok((idx, image_id_s, data_res)) = rx.recv() {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let image_id = &image_id_s;
                let start = std::time::Instant::now();

                let (input_data, encuadre) = match data_res {
                    Ok(d) => d,
                    Err(err) => {
                        let _ = app_clone.emit(
                            "inference:error",
                            serde_json::json!({
                                "jobId": &job_id_owned,
                                "imageId": image_id,
                                "error": err,
                            }),
                        );
                        continue;
                    }
                };

                let params = super::ort_runner::InferenceParams {
                    conf_threshold,
                    iou_threshold,
                    input_size,
                    num_classes,
                    task: &task_owned,
                    format_hint: output_format_owned.as_deref(),
                };
                // Un pánico en un parser (modelo con una salida inesperada) no
                // debe matar el hilo: se perderían las anotaciones pendientes y
                // la UI no recibiría nunca `inference:completed`.
                let corrida = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    super::ort_runner::run_inference_prepared(&mut session, input_data, params)
                }))
                .unwrap_or_else(|_| {
                    Err("El modelo devolvió una salida que no se pudo interpretar".to_string())
                });
                match corrida {
                    Ok(result) => {
                        let ai_annotations = match result {
                            super::ort_runner::InferenceResult::Detections(detections) => {
                                let detections =
                                    super::ort_runner::deshacer_encuadre(detections, &encuadre);
                                detections_to_annotations(
                                    &detections,
                                    &class_names_owned,
                                    &app_clone,
                                    &project_id_owned,
                                    &model_id_owned,
                                    (encuadre.orig_w, encuadre.orig_h),
                                )
                            }
                            super::ort_runner::InferenceResult::Classifications(
                                classifications,
                            ) => classifications_to_annotations(
                                &classifications,
                                &class_names_owned,
                                &app_clone,
                                &project_id_owned,
                                &model_id_owned,
                            ),
                        };

                        let ann_count = ai_annotations.len();
                        let elapsed = start.elapsed().as_millis() as f64;
                        study_latencies.push(elapsed);

                        log::info!(
                            "[ONNX Inference] image={} annotations={} time={:.0}ms",
                            image_id,
                            ann_count,
                            elapsed
                        );

                        pending.push((image_id.clone(), ai_annotations));
                        if pending.len() >= FLUSH_EVERY {
                            flush_ai_annotations_batch(&app_clone, &project_id_owned, &mut pending);
                        }

                        let _ = app_clone.emit(
                            "inference:progress",
                            &InferenceProgressEvent {
                                job_id: job_id_owned.clone(),
                                current: idx + 1,
                                total,
                                image_id: image_id.clone(),
                                predictions_count: ann_count,
                            },
                        );

                        let _ = app_clone.emit(
                            "inference:result",
                            serde_json::json!({
                                "jobId": &job_id_owned,
                                "imageId": image_id,
                                "predictionsCount": ann_count,
                                "inferenceTimeMs": elapsed,
                                "current": idx + 1,
                                "total": total,
                            }),
                        );
                    }
                    Err(err) => {
                        let _ = app_clone.emit(
                            "inference:error",
                            serde_json::json!({
                                "jobId": &job_id_owned,
                                "imageId": image_id,
                                "error": err,
                            }),
                        );
                    }
                }
            }

            // Flush final del batch pendiente.
            if !pending.is_empty() {
                flush_ai_annotations_batch(&app_clone, &project_id_owned, &mut pending);
            }

            let _ = app_clone.emit(
                "inference:completed",
                serde_json::json!({ "jobId": &job_id_owned }),
            );
            study_latencies.finish();

            if let Ok(mut flags) = cancel_flags.lock() {
                flags.remove(&job_id_owned);
            }
        });

        Ok(())
    }

    /// Inferencia con Python (para modelos .pt)
    fn start_python_inference(
        &self,
        state: &AppState,
        app: &AppHandle,
        job: InferenceJob<'_>,
    ) -> Result<(), String> {
        let InferenceJob {
            job_id,
            model_path,
            model_info,
            image_paths,
            config,
            project_id,
            ..
        } = job;

        let python = crate::training::python_env::venv_python()?;
        if !python.exists() {
            return Err("Entorno Python no configurado. Ejecuta setup primero.".to_string());
        }

        let script_content = scripts::generate_pt_inference_script(
            model_path,
            image_paths,
            config,
            &model_info.task,
        );

        // Escribir script temporal
        let script_dir = state.data_dir.join("inference").join(job_id);
        std::fs::create_dir_all(&script_dir)
            .map_err(|e| format!("Error creando directorio de inferencia: {e}"))?;
        let script_path = script_dir.join("infer.py");
        std::fs::write(&script_path, &script_content)
            .map_err(|e| format!("Error escribiendo script: {e}"))?;

        // Spawn proceso Python
        let mut cmd = Command::new(&python);
        cmd.args(["-u", &script_path.to_string_lossy()])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        crate::training::hide_console_window(&mut cmd);

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Error iniciando inferencia Python: {e}"))?;

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        {
            let mut procs = self.processes.lock().map_err(|e| e.to_string())?;
            procs.insert(job_id.to_string(), child);
        }

        let app_clone = app.clone();
        let processes = self.processes.clone();
        let job_id_thread = job_id.to_string();
        let model_id_owned = model_info.id.clone();
        let project_id_owned = project_id.to_string();
        let mut study_latencies =
            super::StudyLatencies::new("torch", std::path::PathBuf::from(model_path));

        // stderr se vacía en su propio hilo: si se lee solo al final, un
        // proceso que escribe mucho en stderr llena la tubería y se bloquea.
        let lector_stderr = stderr.map(|stderr| {
            std::thread::spawn(move || {
                let mut ultimas: std::collections::VecDeque<String> =
                    std::collections::VecDeque::new();
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    if ultimas.len() == 200 {
                        ultimas.pop_front();
                    }
                    ultimas.push_back(line);
                }
                ultimas.into_iter().collect::<Vec<_>>().join("\n")
            })
        });

        std::thread::spawn(move || {
            let mut completado = false;
            if let Some(stdout) = stdout {
                let reader = BufReader::new(stdout);
                for line in reader.lines().map_while(Result::ok) {
                    if let Some(json_str) = line.strip_prefix("ANNOTIX_EVENT:") {
                        if let Ok(event) = serde_json::from_str::<serde_json::Value>(json_str) {
                            if event["type"].as_str() == Some("result") {
                                study_latencies
                                    .push(event["inferenceTimeMs"].as_f64().unwrap_or(0.0));
                            }
                            if event["type"].as_str() == Some("completed") {
                                completado = true;
                            }
                            handle_python_event(
                                &app_clone,
                                &job_id_thread,
                                &model_id_owned,
                                &project_id_owned,
                                &event,
                            );
                        }
                    }
                }
            }
            study_latencies.finish();

            // Esperar fin del proceso. Si ya no está en el mapa, lo canceló
            // `cancel_inference`, que también lo esperó.
            let hijo = processes.lock().ok().and_then(|mut p| p.remove(&job_id_thread));
            let cancelado = hijo.is_none();
            let exito = hijo
                .map(|mut child| child.wait().map(|s| s.success()).unwrap_or(false))
                .unwrap_or(false);
            let salida_err = lector_stderr
                .and_then(|h| h.join().ok())
                .unwrap_or_default();

            if !cancelado && !exito {
                let _ = app_clone.emit(
                    "inference:error",
                    serde_json::json!({
                        "jobId": &job_id_thread,
                        "error": if salida_err.is_empty() {
                            "El proceso de inferencia terminó con error".to_string()
                        } else {
                            salida_err
                        },
                    }),
                );
            } else if !completado {
                // Cancelado, o el script terminó sin anunciarlo: la UI tiene que
                // salir de "ejecutando" igual.
                let _ = app_clone.emit(
                    "inference:completed",
                    serde_json::json!({ "jobId": &job_id_thread }),
                );
            }

            let _ = std::fs::remove_dir_all(&script_dir);
        });

        Ok(())
    }

    /// Cancela una inferencia activa (Python o ONNX nativo)
    pub fn cancel_inference(&self, job_id: &str) -> Result<(), String> {
        // Intentar cancelar proceso Python
        {
            let mut procs = self.processes.lock().map_err(|e| e.to_string())?;
            if let Some(mut child) = procs.remove(job_id) {
                child.kill().map_err(|e| format!("Error cancelando: {e}"))?;
                // Sin `wait` el proceso queda zombi hasta que la app se cierra.
                let _ = child.wait();
                return Ok(());
            }
        }

        // Intentar cancelar job ONNX nativo
        {
            let flags = self.cancel_flags.lock().map_err(|e| e.to_string())?;
            if let Some(flag) = flags.get(job_id) {
                flag.store(true, Ordering::Relaxed);
                return Ok(());
            }
        }

        Err("No se encontró proceso de inferencia activo".to_string())
    }
}

/// Maneja eventos del script Python de inferencia
fn handle_python_event(
    app: &AppHandle,
    job_id: &str,
    model_id: &str,
    project_id: &str,
    event: &serde_json::Value,
) {
    let event_type = event["type"].as_str().unwrap_or("");

    match event_type {
        "result" => {
            let image_id = event["imageId"].as_str().unwrap_or("").to_string();
            let current = event["current"].as_u64().unwrap_or(0) as usize;
            let total = event["total"].as_u64().unwrap_or(0) as usize;
            let inference_time = event["inferenceTimeMs"].as_f64().unwrap_or(0.0);

            let ai_annotations: Vec<AnnotationEntry> = event["predictions"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|p| {
                            let class_name = p["className"].as_str()?.to_string();
                            let confidence = p["confidence"].as_f64()?;
                            let model_class_id = p["classId"].as_u64().unwrap_or(0) as usize;

                            // Misma resolución que la ruta ONNX: mapeo manual,
                            // nombre, clase única o autocreación. Antes solo se
                            // buscaba por nombre y lo que no casaba se perdía.
                            let class_id = resolve_project_class(
                                app,
                                project_id,
                                &class_name,
                                model_class_id,
                                model_id,
                            )?;

                            let mut data = p["data"].clone();
                            let mut annotation_type = super::infer_annotation_type(&data);
                            // Clasificación: la etiqueta es el id de clase del
                            // proyecto, que solo se conoce aquí.
                            if annotation_type == "classification" {
                                data = serde_json::json!({ "labels": [class_id] });
                                annotation_type = tipo_clasificacion(app, project_id);
                            }

                            Some(AnnotationEntry {
                                id: uuid::Uuid::new_v4().to_string(),
                                annotation_type,
                                class_id,
                                data,
                                source: "ai".to_string(),
                                confidence: Some(confidence),
                                model_class_name: Some(class_name),
                                created_by: None,
                                track_id: None,
                                origin: Some("model".to_string()),
                                model_id: Some(model_id.to_string()),
                                review: Some("unreviewed".to_string()),
                                reviewed_by: None,
                                reviewed_at: None,
                                created_at: Some(crate::store::images::js_timestamp_pub()),
                                updated_at: None,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();

            let pred_count = ai_annotations.len();
            save_ai_annotations(app, project_id, &image_id, ai_annotations);

            let _ = app.emit(
                "inference:progress",
                &InferenceProgressEvent {
                    job_id: job_id.to_string(),
                    current,
                    total,
                    image_id: image_id.clone(),
                    predictions_count: pred_count,
                },
            );

            let _ = app.emit(
                "inference:result",
                serde_json::json!({
                    "jobId": job_id,
                    "imageId": image_id,
                    "predictionsCount": pred_count,
                    "inferenceTimeMs": inference_time,
                    "current": current,
                    "total": total,
                }),
            );
        }
        "error" => {
            let _ = app.emit(
                "inference:error",
                serde_json::json!({
                    "jobId": job_id,
                    "imageId": event["imageId"].as_str().unwrap_or(""),
                    "error": event["error"].as_str().unwrap_or("Error desconocido"),
                }),
            );
        }
        "completed" => {
            let _ = app.emit(
                "inference:completed",
                serde_json::json!({ "jobId": job_id }),
            );
        }
        _ => {}
    }
}

/// Resuelve el class_id del proyecto para una detección.
///
/// Estrategia (en orden de prioridad):
/// 1. Mapping manual del usuario en `class_mapping` (máxima prioridad).
/// 2. Match exacto por nombre (case-insensitive) con clases del proyecto.
/// 3. Single-class fallback: solo si modelo y proyecto tienen exactamente 1 clase.
/// 4. Auto-crear clase en el proyecto y persistir mapping en el modelo.
fn resolve_project_class(
    app: &AppHandle,
    project_id: &str,
    model_class_name: &str,
    model_class_id: usize,
    model_id: &str,
) -> Option<i64> {
    use tauri::Manager;
    let state = app.state::<AppState>();

    // Intento rápido read-only: 1, 2, 3.
    let fast = state
        .with_project(project_id, |pf| {
            let model = pf.inference_models.iter().find(|m| m.id == model_id);

            if let Some(model) = model {
                if let Some(mapping) = model
                    .class_mapping
                    .iter()
                    .find(|m| m.model_class_id == model_class_id)
                {
                    if let Some(ref pid) = mapping.project_class_id {
                        if let Ok(id) = pid.parse::<i64>() {
                            if pf.classes.iter().any(|c| c.id == id) {
                                return Some(id);
                            }
                        }
                    }
                }
            }

            if !model_class_name.is_empty() {
                if let Some(cls) = pf
                    .classes
                    .iter()
                    .find(|c| c.name.eq_ignore_ascii_case(model_class_name))
                {
                    return Some(cls.id);
                }
            }

            let model_single = model.map(|m| m.class_names.len() == 1).unwrap_or(false);
            if model_single && pf.classes.len() == 1 {
                return Some(pf.classes[0].id);
            }

            None
        })
        .ok()
        .flatten();

    if let Some(id) = fast {
        return Some(id);
    }

    // Fallback: auto-crear clase en proyecto + persistir mapping en modelo.
    state
        .with_project_mut_ret(project_id, |pf| {
            // Re-check por carrera (otro frame puede haberla creado)
            if !model_class_name.is_empty() {
                if let Some(cls) = pf
                    .classes
                    .iter()
                    .find(|c| c.name.eq_ignore_ascii_case(model_class_name))
                {
                    let id = cls.id;
                    persist_mapping(pf, model_id, model_class_id, model_class_name, id);
                    return id;
                }
            }

            let name = if model_class_name.is_empty() {
                format!("class_{}", model_class_id)
            } else {
                model_class_name.to_string()
            };
            // Con ids no contiguos (clases borradas o importadas), `len()`
            // puede coincidir con un id que ya existe.
            let new_id = pf.classes.iter().map(|c| c.id + 1).max().unwrap_or(0);
            let color = crate::import::generate_color(new_id as usize);
            pf.classes.push(crate::store::project_file::ClassDef {
                id: new_id,
                name: name.clone(),
                color,
                description: Some(format!("Auto-creada desde modelo {}", model_id)),
            });
            persist_mapping(pf, model_id, model_class_id, &name, new_id);
            log::info!(
                "[Inference] Auto-creada clase '{}' (id={}) desde modelo {} (model_class_id={})",
                name,
                new_id,
                model_id,
                model_class_id
            );
            new_id
        })
        .ok()
}

fn persist_mapping(
    pf: &mut crate::store::project_file::ProjectFile,
    model_id: &str,
    model_class_id: usize,
    model_class_name: &str,
    project_class_id: i64,
) {
    use crate::store::project_file::ClassMapping;
    if let Some(m) = pf.inference_models.iter_mut().find(|m| m.id == model_id) {
        while m.class_names.len() <= model_class_id {
            m.class_names.push(format!("class_{}", m.class_names.len()));
        }
        if !model_class_name.is_empty() {
            m.class_names[model_class_id] = model_class_name.to_string();
        }
        let pid_str = project_class_id.to_string();
        let resolved_name = m.class_names[model_class_id].clone();
        if let Some(existing) = m
            .class_mapping
            .iter_mut()
            .find(|x| x.model_class_id == model_class_id)
        {
            existing.model_class_name = resolved_name;
            existing.project_class_id = Some(pid_str);
        } else {
            m.class_mapping.push(ClassMapping {
                model_class_id,
                model_class_name: resolved_name,
                project_class_id: Some(pid_str),
            });
        }
    }
}

/// Umbral de confianza a partir del cual un keypoint se da por visible. Es el
/// que usa ultralytics al dibujar poses.
const KPT_VISIBLE: f64 = 0.5;

/// Nombres de los 17 puntos de COCO, que es el esqueleto de los modelos de pose
/// de ultralytics. Con otro número de puntos se usan nombres genéricos.
const COCO17: [&str; 17] = [
    "nose", "left_eye", "right_eye", "left_ear", "right_ear", "left_shoulder",
    "right_shoulder", "left_elbow", "right_elbow", "left_wrist", "right_wrist",
    "left_hip", "right_hip", "left_knee", "right_knee", "left_ankle", "right_ankle",
];

/// Tipo y `data` de la anotación que corresponde a una detección, en el
/// esquema que lee el canvas (`src/lib/db.ts`):
///
/// - `bbox`: esquina superior izquierda + tamaño, en píxeles.
/// - `obb`: **centro** + tamaño + `rotation` en **grados**. Antes salía la
///   esquina de la caja sin rotar y un `angle` en radianes que el canvas no lee:
///   la caja se dibujaba desplazada y sin girar.
/// - `keypoints`: `points: [{x, y, visible, name}]` + `skeletonType`. Antes salía
///   un `keypoints: [{x, y, confidence}]` que el canvas no sabe pintar.
/// - `polygon`: `points: [{x, y}]`.
pub(crate) fn detection_data(
    det: &super::ort_runner::Detection,
    img_w: f64,
    img_h: f64,
) -> (String, serde_json::Value) {
    let px = det.x * img_w;
    let py = det.y * img_h;
    let pw = det.width * img_w;
    let ph = det.height * img_h;

    if let Some(ref polygon) = det.polygon {
        let points: Vec<serde_json::Value> = polygon
            .iter()
            .map(|(pt_x, pt_y)| serde_json::json!({"x": pt_x * img_w, "y": pt_y * img_h}))
            .collect();
        return (
            "polygon".to_string(),
            serde_json::json!({"points": points, "closed": true}),
        );
    }
    if let Some(angle) = det.angle {
        return (
            "obb".to_string(),
            serde_json::json!({
                "x": px + pw / 2.0,
                "y": py + ph / 2.0,
                "width": pw,
                "height": ph,
                "rotation": angle.to_degrees().rem_euclid(360.0),
            }),
        );
    }
    if let Some(ref keypoints) = det.keypoints {
        let coco = keypoints.len() == COCO17.len();
        let points: Vec<serde_json::Value> = keypoints
            .iter()
            .enumerate()
            .map(|(i, kp)| {
                serde_json::json!({
                    "x": kp.x * img_w,
                    "y": kp.y * img_h,
                    "visible": kp.confidence >= KPT_VISIBLE,
                    "name": if coco { COCO17[i].to_string() } else { format!("point_{}", i) },
                    "confidence": kp.confidence,
                })
            })
            .collect();
        let skeleton = match keypoints.len() {
            17 => "coco-17",
            33 => "mediapipe-33",
            21 => "mediapipe-hand-21",
            _ => "custom",
        };
        return (
            "keypoints".to_string(),
            serde_json::json!({
                "points": points,
                "skeletonType": skeleton,
                "x": px, "y": py, "width": pw, "height": ph,
            }),
        );
    }
    (
        "bbox".to_string(),
        serde_json::json!({"x": px, "y": py, "width": pw, "height": ph}),
    )
}

/// ¿Es una propuesta del modelo que nadie ha revisado todavía?
///
/// Solo estas se reemplazan al relanzar la inferencia. Una etiqueta aceptada o
/// corregida ya es trabajo del usuario aunque conserve `source: "ai"` como
/// procedencia: antes se borraban todas las `ai`, y volver a lanzar el modelo
/// sobre una imagen revisada tiraba la revisión.
pub(crate) fn es_propuesta_sin_revisar(a: &AnnotationEntry) -> bool {
    a.source == "ai" && matches!(a.review.as_deref(), None | Some("unreviewed"))
}

fn iou_cajas(a: &serde_json::Value, b: &serde_json::Value) -> f64 {
    let caja = |v: &serde_json::Value| -> Option<(f64, f64, f64, f64)> {
        Some((
            v.get("x")?.as_f64()?,
            v.get("y")?.as_f64()?,
            v.get("width")?.as_f64()?,
            v.get("height")?.as_f64()?,
        ))
    };
    let (Some(a), Some(b)) = (caja(a), caja(b)) else {
        return 0.0;
    };
    let ix = (a.0 + a.2).min(b.0 + b.2) - a.0.max(b.0);
    let iy = (a.1 + a.3).min(b.1 + b.3) - a.1.max(b.1);
    if ix <= 0.0 || iy <= 0.0 {
        return 0.0;
    }
    let inter = ix * iy;
    let union = a.2 * a.3 + b.2 * b.3 - inter;
    if union <= 0.0 {
        0.0
    } else {
        inter / union
    }
}

/// Sustituye en `existentes` las propuestas sin revisar por `nuevas`.
///
/// Las etiquetas ya revisadas (y las manuales) se conservan, y una propuesta
/// nueva que coincide con una de ellas —misma clase, mismo tipo y cajas casi
/// idénticas— no se añade: sería volver a proponer lo que el usuario ya aceptó.
pub(crate) fn reemplazar_propuestas(
    existentes: &mut Vec<AnnotationEntry>,
    nuevas: Vec<AnnotationEntry>,
) {
    existentes.retain(|a| !es_propuesta_sin_revisar(a));
    let conservadas = existentes.len();
    for nueva in nuevas {
        let repetida = existentes[..conservadas].iter().any(|vieja| {
            vieja.class_id == nueva.class_id
                && vieja.annotation_type == nueva.annotation_type
                && (matches!(
                    nueva.annotation_type.as_str(),
                    "classification" | "multi-label-classification"
                ) || iou_cajas(&vieja.data, &nueva.data) > 0.9)
        });
        if !repetida {
            existentes.push(nueva);
        }
    }
}

/// Convierte detecciones ONNX a AnnotationEntry, determinando el tipo según los campos.
/// Las coordenadas se denormalizan de (0..1) a píxeles absolutos para compatibilidad
/// con el sistema de anotaciones del canvas.
fn detections_to_annotations(
    detections: &[super::ort_runner::Detection],
    class_names: &[String],
    app: &AppHandle,
    project_id: &str,
    model_id: &str,
    img_dims: (u32, u32),
) -> Vec<AnnotationEntry> {
    let (img_w, img_h) = (img_dims.0 as f64, img_dims.1 as f64);

    let mut mapped = 0usize;
    let mut unmapped = 0usize;

    let result: Vec<AnnotationEntry> = detections
        .iter()
        .filter_map(|det| {
            let class_name = class_names
                .get(det.class_id)
                .cloned()
                .unwrap_or_else(|| det.class_id.to_string());

            let class_id =
                match resolve_project_class(app, project_id, &class_name, det.class_id, model_id) {
                    Some(id) => {
                        mapped += 1;
                        id
                    }
                    None => {
                        unmapped += 1;
                        return None;
                    }
                };

            let (annotation_type, data) = detection_data(det, img_w, img_h);

            Some(AnnotationEntry {
                id: uuid::Uuid::new_v4().to_string(),
                annotation_type,
                class_id,
                data,
                source: "ai".to_string(),
                confidence: Some(det.confidence),
                model_class_name: Some(class_name),
                created_by: None,
                track_id: None,
                origin: Some("model".to_string()),
                model_id: Some(model_id.to_string()),
                review: Some("unreviewed".to_string()),
                reviewed_by: None,
                reviewed_at: None,
                created_at: Some(crate::store::images::js_timestamp_pub()),
                updated_at: None,
            })
        })
        .collect();

    if unmapped > 0 {
        log::warn!(
            "[Inference] {} detecciones mapeadas, {} descartadas (error al auto-crear clase)",
            mapped,
            unmapped
        );
    } else {
        log::info!(
            "[Inference] {} detecciones mapeadas a clases del proyecto",
            mapped
        );
    }

    result
}

/// Tipo de anotación de clasificación que usa el proyecto.
fn tipo_clasificacion(app: &AppHandle, project_id: &str) -> String {
    use tauri::Manager;
    let tipo = app
        .state::<AppState>()
        .with_project(project_id, |pf| pf.project_type.clone())
        .unwrap_or_default();
    if tipo == "multi-label-classification" {
        tipo
    } else {
        "classification".to_string()
    }
}

/// Convierte clasificaciones ONNX a AnnotationEntry
fn classifications_to_annotations(
    classifications: &[super::ort_runner::Classification],
    class_names: &[String],
    app: &AppHandle,
    project_id: &str,
    model_id: &str,
) -> Vec<AnnotationEntry> {
    let top = match classifications.first() {
        Some(c) => c,
        None => return vec![],
    };

    let class_name = class_names
        .get(top.class_id)
        .cloned()
        .unwrap_or_else(|| top.class_id.to_string());

    let class_id = resolve_project_class(app, project_id, &class_name, top.class_id, model_id);

    match class_id {
        Some(id) => vec![AnnotationEntry {
            id: uuid::Uuid::new_v4().to_string(),
            // Una clasificación es una etiqueta de imagen, no una caja. Antes
            // salía como un `bbox` de 1 px en la esquina, que el panel de
            // clasificación no lee y que exportaba una caja falsa.
            annotation_type: tipo_clasificacion(app, project_id),
            class_id: id,
            data: serde_json::json!({ "labels": [id] }),
            source: "ai".to_string(),
            confidence: Some(top.confidence),
            model_class_name: Some(class_name),
            created_by: None,
            track_id: None,
            origin: Some("model".to_string()),
            model_id: Some(model_id.to_string()),
            review: Some("unreviewed".to_string()),
            reviewed_by: None,
            reviewed_at: None,
            created_at: Some(crate::store::images::js_timestamp_pub()),
            updated_at: None,
        }],
        None => {
            log::warn!("[Inference] Clasificación descartada: proyecto sin clases definidas");
            vec![]
        }
    }
}

/// Flush batched de varias imágenes en un único `with_project_mut` (1 sola
/// reescritura de project.json + 1 solo emit al frontend). Vacía el buffer.
fn flush_ai_annotations_batch(
    app: &AppHandle,
    project_id: &str,
    pending: &mut Vec<(String, Vec<AnnotationEntry>)>,
) {
    use tauri::Manager;
    if pending.is_empty() {
        return;
    }
    let batch = std::mem::take(pending);
    let state = app.state::<AppState>();
    let _ = state.with_project_mut(project_id, |pf| {
        let mut by_id: std::collections::HashMap<String, Vec<AnnotationEntry>> =
            std::collections::HashMap::with_capacity(batch.len());
        for (img_id, anns) in batch {
            by_id.entry(img_id).or_default().extend(anns);
        }
        for img in pf.images.iter_mut() {
            if let Some(new_anns) = by_id.remove(&img.id) {
                reemplazar_propuestas(&mut img.annotations, new_anns);
                if !img.annotations.is_empty() {
                    img.status = "annotated".to_string();
                }
            }
        }
    });
    let _ = app.emit(
        "db:images-changed",
        serde_json::json!({
            "projectId": project_id,
            "action": "updated",
        }),
    );
}

/// Sustituye las propuestas sin revisar de la imagen por las nuevas
fn save_ai_annotations(
    app: &AppHandle,
    project_id: &str,
    image_id: &str,
    annotations: Vec<AnnotationEntry>,
) {
    use tauri::Manager;
    let state = app.state::<AppState>();
    let _ = state.with_project_mut(project_id, |pf| {
        if let Some(img) = pf.images.iter_mut().find(|i| i.id == image_id) {
            // Solo se sustituyen las propuestas que nadie ha revisado.
            reemplazar_propuestas(&mut img.annotations, annotations);
            // Actualizar status
            if !img.annotations.is_empty() {
                img.status = "annotated".to_string();
            }
        }
    });
    // Notificar al frontend que las anotaciones cambiaron
    let _ = app.emit(
        "db:images-changed",
        serde_json::json!({
            "projectId": project_id,
            "action": "updated",
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference::ort_runner::{Detection, Keypoint};

    fn det() -> Detection {
        Detection {
            class_id: 0,
            confidence: 0.9,
            x: 0.25,
            y: 0.25,
            width: 0.5,
            height: 0.5,
            angle: None,
            keypoints: None,
            polygon: None,
        }
    }

    #[test]
    fn obb_sale_con_centro_y_grados() {
        let mut d = det();
        d.angle = Some(std::f64::consts::FRAC_PI_4);
        let (tipo, data) = detection_data(&d, 200.0, 100.0);
        assert_eq!(tipo, "obb");
        // El mismo esquema que lee el exportador (`parse_obb`) y el canvas.
        let obb = crate::export::parse_obb(&data).expect("esquema OBB");
        assert_eq!((obb.x, obb.y), (100.0, 50.0));
        assert_eq!((obb.width, obb.height), (100.0, 50.0));
        assert!((obb.rotation - 45.0).abs() < 1e-9);
        assert!(data.get("angle").is_none());
    }

    #[test]
    fn pose_sale_como_points_con_visibilidad() {
        let mut d = det();
        d.keypoints = Some(vec![
            Keypoint { x: 0.5, y: 0.5, confidence: 0.9 },
            Keypoint { x: 0.1, y: 0.2, confidence: 0.1 },
        ]);
        let (tipo, data) = detection_data(&d, 200.0, 100.0);
        assert_eq!(tipo, "keypoints");
        let kp = crate::export::parse_keypoints(&data).expect("esquema de keypoints");
        assert_eq!(kp.points.len(), 2);
        assert_eq!((kp.points[0].x, kp.points[0].y), (100.0, 50.0));
        assert!(kp.points[0].visible);
        assert!(!kp.points[1].visible);
        assert_eq!(data["skeletonType"], "custom");
        assert!(data.get("keypoints").is_none());
    }

    fn ann(source: &str, review: Option<&str>, x: f64) -> AnnotationEntry {
        let mut a = crate::import::create_annotation(
            0,
            "bbox",
            serde_json::json!({"x": x, "y": 0.0, "width": 10.0, "height": 10.0}),
        );
        a.source = source.to_string();
        a.review = review.map(str::to_string);
        a
    }

    #[test]
    fn relanzar_no_borra_lo_revisado() {
        let mut existentes = vec![
            ann("user", None, 0.0),
            ann("ai", Some("unreviewed"), 20.0),
            ann("ai", Some("accepted"), 40.0),
            ann("ai", Some("corrected"), 60.0),
        ];
        let nuevas = vec![
            // Coincide con la aceptada: no se vuelve a proponer.
            ann("ai", Some("unreviewed"), 40.0),
            ann("ai", Some("unreviewed"), 80.0),
        ];
        reemplazar_propuestas(&mut existentes, nuevas);
        let xs: Vec<f64> = existentes
            .iter()
            .map(|a| a.data["x"].as_f64().unwrap())
            .collect();
        assert_eq!(xs, [0.0, 40.0, 60.0, 80.0]);
        assert_eq!(existentes[1].review.as_deref(), Some("accepted"));
    }
}
