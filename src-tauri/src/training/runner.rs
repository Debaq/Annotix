use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use tauri::{AppHandle, Emitter, Manager};

use super::dataset;
use super::python_env;
use super::scripts;
use super::{
    ExecutionMode, ExportedModel, GpuInfo, TrainingConfig, TrainingEpochMetrics,
    TrainingProgressEvent, TrainingRequest, TrainingResult,
};
use crate::store::project_file::ImageEntry;
use crate::store::AppState;

/// Rechaza un entrenamiento local que el equipo no puede sostener.
///
/// Sólo mira los backends que declaran `gpu_requirement: "required"`, y sólo en
/// ejecución local: en la nube o en el paquete descargable el acelerador lo pone
/// la otra máquina.
///
/// El usuario puede lanzarlo igual con `allowCpu: true` en los parámetros del
/// backend. Esa puerta existe a propósito —alguien con mucha RAM y paciencia
/// tiene derecho a intentarlo— y es explícita: lo que no puede pasar es que la
/// app lo lance sola y el proceso muera sin decir por qué.
fn comprobar_acelerador(request: &TrainingRequest) -> Result<(), String> {
    if request.execution_mode != ExecutionMode::Local {
        return Ok(());
    }
    if super::backends::acelerador_requerido(&request.backend) != "required" {
        return Ok(());
    }
    if request
        .backend_params
        .get("allowCpu")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        log::warn!(
            "{:?} pide acelerador y se lanza en CPU a petición explícita del usuario",
            request.backend
        );
        return Ok(());
    }

    let gpu = super::gpu::detect_gpu().unwrap_or(GpuInfo {
        cuda_available: false,
        cuda_version: None,
        gpus: vec![],
        mps_available: false,
    });
    if gpu.cuda_available || gpu.mps_available {
        return Ok(());
    }

    Err(format!(
        "{:?} necesita GPU para entrenar aquí: procesa teselas de 256×256 completas y en \
         CPU el sistema acaba matando el proceso. Puedes entrenarlo en la nube o \
         descargando el paquete, o lanzarlo igual bajo tu responsabilidad.",
        request.backend
    ))
}

pub struct TrainingProcessManager {
    processes: Arc<Mutex<HashMap<String, Child>>>,
}

impl TrainingProcessManager {
    pub fn new() -> Self {
        Self {
            processes: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Inicia un entrenamiento: prepara dataset, genera script, spawna proceso
    pub fn start_training(
        &self,
        state: &AppState,
        app: &AppHandle,
        project_id: &str,
        job_id: &str,
        config: TrainingConfig,
    ) -> Result<(), String> {
        let python = python_env::venv_python()?;
        if !python.exists() {
            return Err("Entorno Python no configurado. Ejecuta setup primero.".to_string());
        }

        // Leer proyecto e imágenes antes de spawn
        let project_dir = state.project_dir(project_id)?;
        let images_dir = state.project_images_dir(project_id)?;
        let job_id_owned = job_id.to_string();

        let mut pf = state.read_project_file(project_id)?;
        // Entrenar con un subconjunto de clases: las demás dejan de existir
        // para este dataset (ver dataset::restrict_to_classes).
        dataset::restrict_to_classes(&mut pf, config.class_ids.as_deref())?;

        // Preparar directorio del dataset (dentro del proyecto)
        let dataset_dir = project_dir.join("training").join(format!("job_{}", job_id));
        std::fs::create_dir_all(&dataset_dir)
            .map_err(|e| format!("Error creando directorio de training: {}", e))?;

        if pf.images.is_empty() {
            state.with_project_mut(project_id, |pf| {
                if let Some(job) = pf.training_jobs.iter_mut().find(|j| j.id == job_id_owned) {
                    job.status = "failed".to_string();
                    job.updated_at = js_timestamp();
                }
            })?;
            return Err("No hay imágenes en el proyecto".to_string());
        }

        // Solo entran al dataset las imágenes anotadas (ver select_trainable_images).
        let raw_images = std::mem::take(&mut pf.images);
        let total_images = raw_images.len();
        let images: Vec<ImageEntry> = dataset::select_trainable_images(
            raw_images,
            &pf.classes,
            dataset::task_uses_background(&config.task),
        );

        if images.is_empty() {
            state.with_project_mut(project_id, |pf| {
                if let Some(job) = pf.training_jobs.iter_mut().find(|j| j.id == job_id_owned) {
                    job.status = "failed".to_string();
                    job.updated_at = js_timestamp();
                }
            })?;
            return Err(format!(
                "Ninguna de las {} imágenes del proyecto tiene anotaciones. \
                 Anota al menos una antes de entrenar.",
                total_images
            ));
        }

        log::info!(
            "Training {}: {} de {} imágenes tienen anotaciones y entran al dataset",
            job_id_owned,
            images.len(),
            total_images
        );

        // Preparar dataset en disco
        let prepared = dataset::prepare_dataset(
            &images_dir,
            &pf,
            &images,
            &dataset_dir,
            config.val_split,
            config.test_split,
            &config.task,
        )?;
        // En clasificación ultralytics exige el directorio, no el yaml (ver
        // scripts::ultralytics_data_arg).
        let data_arg = scripts::ultralytics_data_arg(&prepared, &config.task)?;

        // Lo que la aumentación del proyecto ya dejó escrito en disco no se
        // vuelve a aplicar en línea: un volteo p=0.5 sobre variantes ya volteadas
        // deshace la mitad. Este camino (YOLO local, el más usado) se lo saltaba.
        let mut config = config;
        scripts::apagar_ejes_materializados(
            &mut config.augmentation,
            &scripts::ejes_materializados_de(&prepared),
        );

        // Generar script
        let script_content = scripts::generate_train_script(&config, &data_arg);
        let script_path = dataset_dir.join("train.py");
        std::fs::write(&script_path, &script_content)
            .map_err(|e| format!("Error escribiendo train.py: {}", e))?;

        // Batch: status→training + rutas en un solo flush
        let ds_str = dataset_dir.to_string_lossy().to_string();
        let result_str = dataset_dir.join("train").to_string_lossy().to_string();
        // El informe del reparto se guarda con el trabajo: una métrica sin saber
        // cómo se repartió el corpus no se puede leer, y reconstruirlo después es
        // imposible porque el dataset preparado se borra.
        let informe = prepared
            .split_report()
            .and_then(|r| serde_json::to_value(r).ok());
        if let Some(r) = prepared.split_report() {
            for aviso in &r.warnings {
                match aviso.class.as_deref() {
                    Some(clase) => log::warn!(
                        "Training {}: aviso de reparto '{}' en la clase '{}'",
                        job_id_owned,
                        aviso.code,
                        clase
                    ),
                    None => log::warn!(
                        "Training {}: aviso de reparto '{}'",
                        job_id_owned,
                        aviso.code
                    ),
                }
            }
        }
        state.with_project_mut(project_id, |pf| {
            if let Some(job) = pf.training_jobs.iter_mut().find(|j| j.id == job_id_owned) {
                job.status = "training".to_string();
                job.dataset_dir = Some(ds_str);
                job.result_dir = Some(result_str);
                job.split_report = informe;
                job.updated_at = js_timestamp();
            }
        })?;

        // Spawn proceso Python
        let mut cmd = Command::new(&python);
        cmd.args(["-u", &script_path.to_string_lossy()])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        super::hide_console_window(&mut cmd);
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Error iniciando entrenamiento: {}", e))?;

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        // Registrar proceso
        {
            let mut procs = self.processes.lock().map_err(|e| e.to_string())?;
            procs.insert(job_id.to_string(), child);
        }

        spawn_monitor_thread(
            app.clone(),
            self.processes.clone(),
            project_dir.clone(),
            job_id.to_string(),
            stdout,
            stderr,
        );

        Ok(())
    }

    /// Inicia entrenamiento multi-backend con TrainingRequest
    pub fn start_training_v2(
        &self,
        state: &AppState,
        app: &AppHandle,
        project_id: &str,
        job_id: &str,
        request: TrainingRequest,
    ) -> Result<(), String> {
        let python = python_env::venv_python()?;
        if !python.exists() {
            return Err("Entorno Python no configurado. Ejecuta setup primero.".to_string());
        }

        // Validar la resolución antes de preparar nada: algunos backends mueren con
        // un error indescifrable si es demasiado baja (ver backends::min_image_size).
        let minima = super::backends::min_image_size(&request.backend);
        if request.image_size < minima {
            return Err(format!(
                "{:?} necesita al menos {} px de resolución (se pidieron {}).",
                request.backend, minima, request.image_size
            ));
        }

        // Y el acelerador: hay backends que en CPU no fallan con un error, los
        // mata el sistema por memoria, y desde la app eso parece un cuelgue sin
        // causa.
        comprobar_acelerador(&request)?;

        let project_dir = state.project_dir(project_id)?;
        let images_dir = state.project_images_dir(project_id)?;
        let job_id_owned = job_id.to_string();

        let mut pf = state.read_project_file(project_id)?;
        dataset::restrict_to_classes(&mut pf, request.class_ids.as_deref())?;

        // NB: status="training" se setea recién antes del spawn (más abajo), no
        // aquí: si la preparación de dataset/scripts falla, el job no debe quedar
        // marcado "training" zombie.

        let dataset_dir = project_dir.join("training").join(format!("job_{}", job_id));
        std::fs::create_dir_all(&dataset_dir)
            .map_err(|e| format!("Error creando directorio de training: {}", e))?;

        // Los backends de series temporales y tabular leen su propio CSV: no
        // deben exigir imágenes ni pasar por el filtro de anotaciones.
        let uses_images = dataset::backend_uses_images(&request.backend);

        if uses_images && pf.images.is_empty() {
            state.with_project_mut(project_id, |pf| {
                if let Some(job) = pf.training_jobs.iter_mut().find(|j| j.id == job_id_owned) {
                    job.status = "failed".to_string();
                    job.updated_at = js_timestamp();
                }
            })?;
            return Err("No hay imágenes en el proyecto".to_string());
        }

        // NB: el CSV tabular lo copia ahora `dataset::prepare_tabular_dataset`, que es
        // quien declara `table_csv` en el contrato. Antes se copiaba aquí, y por eso el
        // paquete descargable (que no pasa por el runner) salía sin datos.
        if request.backend == super::TrainingBackend::Sklearn && pf.tabular_data.is_empty() {
            state.with_project_mut(project_id, |pf| {
                if let Some(job) = pf.training_jobs.iter_mut().find(|j| j.id == job_id_owned) {
                    job.status = "failed".to_string();
                    job.updated_at = js_timestamp();
                }
            })?;
            return Err("No hay datos tabulares en el proyecto".to_string());
        }

        // Solo entran al dataset las imágenes anotadas (ver select_trainable_images).
        let total_images = pf.images.len();
        let images: Vec<crate::store::project_file::ImageEntry> = if uses_images {
            dataset::select_trainable_images(
                pf.images.clone(),
                &pf.classes,
                dataset::task_uses_background(&request.task),
            )
        } else {
            Vec::new()
        };

        if uses_images && images.is_empty() {
            state.with_project_mut(project_id, |pf| {
                if let Some(job) = pf.training_jobs.iter_mut().find(|j| j.id == job_id_owned) {
                    job.status = "failed".to_string();
                    job.updated_at = js_timestamp();
                }
            })?;
            return Err(format!(
                "Ninguna de las {} imágenes del proyecto tiene anotaciones. \
                 Anota al menos una antes de entrenar.",
                total_images
            ));
        }

        if uses_images {
            log::info!(
                "Training {}: {} de {} imágenes tienen anotaciones y entran al dataset",
                job_id_owned,
                images.len(),
                total_images
            );
        }

        // Prepare dataset using backend router
        let prepared = dataset::prepare_dataset_for_backend(
            &images_dir,
            &pf,
            &images,
            &dataset_dir,
            dataset::DatasetSpec {
                ts: dataset::TsSpec::from_backend_params(&request.backend_params),
                val_split: request.val_split,
                test_split: request.test_split,
                task: &request.task,
                backend: &request.backend,
            },
        )?;

        // Generate scripts
        let script_files = scripts::generate_train_script_for_backend(&request, &prepared)?;

        // Write all generated files
        for (filename, content) in &script_files {
            let path = dataset_dir.join(filename);
            std::fs::write(&path, content)
                .map_err(|e| format!("Error escribiendo {}: {}", filename, e))?;
        }

        let script_path = dataset_dir.join("train.py");

        let ds_str = dataset_dir.to_string_lossy().to_string();
        let result_str = dataset_dir.join("train").to_string_lossy().to_string();
        // El informe del reparto se guarda con el trabajo: una métrica sin saber
        // cómo se repartió el corpus no se puede leer, y reconstruirlo después es
        // imposible porque el dataset preparado se borra.
        let informe = prepared
            .split_report()
            .and_then(|r| serde_json::to_value(r).ok());
        if let Some(r) = prepared.split_report() {
            for aviso in &r.warnings {
                match aviso.class.as_deref() {
                    Some(clase) => log::warn!(
                        "Training {}: aviso de reparto '{}' en la clase '{}'",
                        job_id_owned,
                        aviso.code,
                        clase
                    ),
                    None => log::warn!(
                        "Training {}: aviso de reparto '{}'",
                        job_id_owned,
                        aviso.code
                    ),
                }
            }
        }
        state.with_project_mut(project_id, |pf| {
            if let Some(job) = pf.training_jobs.iter_mut().find(|j| j.id == job_id_owned) {
                job.status = "training".to_string();
                job.dataset_dir = Some(ds_str);
                job.result_dir = Some(result_str);
                job.split_report = informe;
                job.updated_at = js_timestamp();
            }
        })?;

        // Spawn Python
        let mut cmd = Command::new(&python);
        cmd.args(["-u", &script_path.to_string_lossy()])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        super::hide_console_window(&mut cmd);
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Error iniciando entrenamiento: {}", e))?;

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let pid = Some(child.id());

        {
            let mut procs = self.processes.lock().map_err(|e| e.to_string())?;
            procs.insert(job_id.to_string(), child);
        }

        // Modo estudio: se registra la partición que el preparador escribió de
        // verdad. Antes se estimaba multiplicando por `val_split`, que con el
        // reparto agrupado ya no coincide: un grupo no se puede partir, así que
        // las cantidades reales se desvían de las pedidas. Los preparadores que
        // no reparten por muestra (serie temporal, tabular) no declaran
        // composición y ahí sigue valiendo la estimación.
        let (n_train, n_val) = match prepared.split() {
            Some(c) => {
                // Con grupos de verdad (fotogramas de un mismo video) el número de
                // imágenes por partición no dice lo que importa: 400 imágenes en
                // train pueden ser dos videos. Se informan las dos cifras.
                if c.groups.train + c.groups.val + c.groups.test
                    < c.items.train + c.items.val + c.items.test
                {
                    log::info!(
                        "Training {}: reparto agrupado — train {} img / {} grupos, \
                         val {} / {}, test {} / {}",
                        job_id,
                        c.items.train,
                        c.groups.train,
                        c.items.val,
                        c.groups.val,
                        c.items.test,
                        c.groups.test,
                    );
                }
                (c.items.train, c.items.val)
            }
            None => {
                let val = (images.len() as f64 * request.val_split).round() as usize;
                (images.len().saturating_sub(val), val)
            }
        };
        super::study_hooks::train_started(
            job_id,
            &format!("{:?}", request.backend).to_lowercase(),
            super::study_hooks::mode_name(&request.execution_mode),
            n_train,
            n_val,
            request.epochs,
            pid,
        );

        spawn_monitor_thread(
            app.clone(),
            self.processes.clone(),
            project_dir.clone(),
            job_id.to_string(),
            stdout,
            stderr,
        );

        Ok(())
    }

    /// Reanuda un entrenamiento YOLO/RT-DETR existente usando `resume=True`
    /// (mismo run dir, last.pt + args.yaml originales, épocas continuas).
    pub fn resume_training(
        &self,
        state: &AppState,
        app: &AppHandle,
        project_id: &str,
        job_id: &str,
    ) -> Result<(), String> {
        let python = python_env::venv_python()?;
        if !python.exists() {
            return Err("Entorno Python no configurado".to_string());
        }

        let project_dir = state.project_dir(project_id)?;
        let pf = state.read_project_file(project_id)?;
        let job = pf
            .training_jobs
            .iter()
            .find(|j| j.id == job_id)
            .ok_or("Job no encontrado")?;

        // Ubicar last.pt
        let result_dir = job
            .result_dir
            .as_ref()
            .ok_or("Job sin result_dir. No se puede reanudar (requiere run previo).")?;
        let last_pt = PathBuf::from(result_dir).join("weights").join("last.pt");
        if !last_pt.exists() {
            return Err(format!("No existe last.pt en {:?}", last_pt));
        }

        let dataset_dir = job.dataset_dir.as_ref().ok_or("Job sin dataset_dir")?;
        let dataset_dir = PathBuf::from(dataset_dir);

        // Generar script de resume en el dataset_dir
        let script = scripts::generate_yolo_resume_script(&last_pt.to_string_lossy());
        let script_path = dataset_dir.join("train_resume.py");
        std::fs::write(&script_path, &script)
            .map_err(|e| format!("Error escribiendo train_resume.py: {}", e))?;

        // Hidratar metrics_history desde results.csv si está vacío (jobs legacy
        // o que crashearon antes de este fix). Idempotente: no toca si ya hay datos.
        let hydrated = hydrate_history_from_results_csv(&PathBuf::from(result_dir));

        // Marcar job como training otra vez
        let job_id_owned = job_id.to_string();
        state.with_project_mut(project_id, |pf| {
            if let Some(job) = pf.training_jobs.iter_mut().find(|j| j.id == job_id_owned) {
                job.status = "training".to_string();
                if job.metrics_history.is_empty() {
                    if let Some(ref h) = hydrated {
                        job.metrics_history = h.clone();
                    }
                }
                job.updated_at = js_timestamp();
            }
        })?;
        let _ = state.flush_project(project_id);

        // Spawn Python
        let mut cmd = Command::new(&python);
        cmd.args(["-u", &script_path.to_string_lossy()])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        super::hide_console_window(&mut cmd);
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Error reanudando entrenamiento: {}", e))?;

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        {
            let mut procs = self.processes.lock().map_err(|e| e.to_string())?;
            procs.insert(job_id.to_string(), child);
        }

        spawn_monitor_thread(
            app.clone(),
            self.processes.clone(),
            project_dir.clone(),
            job_id.to_string(),
            stdout,
            stderr,
        );

        Ok(())
    }

    /// Cancela un entrenamiento activo
    pub fn cancel_training(&self, job_id: &str) -> Result<(), String> {
        let mut procs = self.processes.lock().map_err(|e| e.to_string())?;
        if let Some(mut child) = procs.remove(job_id) {
            child
                .kill()
                .map_err(|e| format!("Error cancelando proceso: {}", e))?;
            super::study_hooks::train_finished(job_id, false, "cancelled");
            Ok(())
        } else {
            Err("No se encontró proceso de entrenamiento activo".to_string())
        }
    }

    /// Verifica si un job está activamente ejecutándose
    pub fn is_running(&self, job_id: &str) -> bool {
        let procs = self.processes.lock().unwrap();
        procs.contains_key(job_id)
    }
}

/// Strip ANSI CSI/OSC escape sequences from text produced por procesos Python
/// (ultralytics colorea con códigos `\x1b[...m`).
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.peek().copied() {
            Some('[') => {
                chars.next();
                for nc in chars.by_ref() {
                    if ('@'..='~').contains(&nc) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                while let Some(nc) = chars.next() {
                    if nc == '\x07' {
                        break;
                    }
                    if nc == '\x1b' {
                        if let Some(&'\\') = chars.peek() {
                            chars.next();
                        }
                        break;
                    }
                }
            }
            Some(_) => {
                chars.next();
            }
            None => {}
        }
    }
    out
}

/// Convierte una línea cruda (potencialmente con `\r` de progress-bars y ANSI)
/// en una o varias líneas limpias, aptas para log viewer.
fn sanitize_log_line(line: &str) -> Vec<String> {
    line.split('\r')
        .map(strip_ansi)
        .map(|s| s.trim_end().to_string())
        .filter(|s| !s.trim().is_empty())
        .collect()
}

/// Procesa una línea de stdout del trainer: si es un evento estructurado
/// (`ANNOTIX_EVENT:`) lo despacha; en caso contrario la sanea y emite/guarda
/// como log legible.
/// Estado por-job para throttle de emisiones de log.
/// Si llegan muchas líneas en <100ms, las acumula y emite el batch en la
/// siguiente ventana (max 10 emit/seg). Siempre se emite el último batch al
/// terminar el job (caller hace flush manual).
#[derive(Default)]
struct LogThrottle {
    last_emit: Option<Instant>,
    pending: Vec<String>,
}

thread_local! {
    static LOG_THROTTLE: std::cell::RefCell<HashMap<String, LogThrottle>> = std::cell::RefCell::new(HashMap::new());
}

fn emit_log_throttled(app: &AppHandle, job_id: &str, message: String) {
    LOG_THROTTLE.with(|cell| {
        let mut map = cell.borrow_mut();
        let entry = map.entry(job_id.to_string()).or_default();
        entry.pending.push(message);
        let now = Instant::now();
        let should_emit = match entry.last_emit {
            None => true,
            Some(t) => now.duration_since(t).as_millis() >= 100,
        };
        if should_emit {
            let batch: Vec<String> = std::mem::take(&mut entry.pending);
            entry.last_emit = Some(now);
            let combined = batch.join("\n");
            let _ = app.emit(
                "training:log",
                serde_json::json!({
                    "jobId": job_id,
                    "message": combined,
                }),
            );
        }
    });
}

/// Procesa una línea de stdout. Devuelve `true` si era el evento `completed`,
/// para que el caller sepa que el job ya transicionó (y no aplique fallback).
fn process_log_line(
    app: &AppHandle,
    job_id: &str,
    line: &str,
    logs: &mut Vec<String>,
    project_dir: &Path,
) -> bool {
    // El marcador puede no estar al principio de la línea: fastai y tqdm escriben
    // barras de progreso con `\r` sin salto final, así que el evento llega pegado a
    // ellas. Buscarlo sólo como prefijo hacía que el progreso de esos backends (tsai
    // entre ellos) no llegara nunca a la UI.
    if let Some(pos) = line.find(EVENT_MARKER) {
        let json_str = &line[pos + EVENT_MARKER.len()..];
        if let Ok(event) = serde_json::from_str::<serde_json::Value>(json_str) {
            return handle_event(app, job_id, &event, project_dir);
        }
        // Segundo intento: `json.dumps` de Python escribe `Infinity`/`NaN` para
        // métricas no finitas (un perfil matricial o una inercia degenerada los
        // produce), y eso no es JSON válido. Antes se perdía el evento entero, con
        // sus métricas buenas incluidas.
        if let Ok(event) = serde_json::from_str::<serde_json::Value>(&sanear_no_finitos(json_str)) {
            return handle_event(app, job_id, &event, project_dir);
        }
        // Marcador sin JSON recuperable: la línea sigue siendo log para el usuario.
    }
    // Acumula en memoria + emite en vivo. La persistencia a project.json la
    // hace el monitor por tiempo (ver spawn_monitor_thread), no por línea, para
    // evitar reescribir el archivo entero en cada burst (antes: O(n²)).
    for clean in sanitize_log_line(line) {
        logs.push(clean.clone());
        emit_log_throttled(app, job_id, clean);
    }
    false
}

/// Máximo de líneas de log que se persisten en project.json (tail). El viewer
/// en vivo recibe todo por evento; aquí solo guardamos las últimas para no
/// inflar project.json ni reescribir un vector enorme. El reporte PDF usa
/// tail(-400), así que esto sobra.
const MAX_PERSISTED_LOG_LINES: usize = 2000;

/// Prefijo con el que los scripts generados emiten eventos estructurados.
const EVENT_MARKER: &str = "ANNOTIX_EVENT:";

/// Reemplaza los literales no finitos de Python por `null` para que el JSON parsee.
pub fn sanear_no_finitos(json: &str) -> String {
    json.replace("-Infinity", "null")
        .replace("Infinity", "null")
        .replace("NaN", "null")
}

/// Persiste un tail acotado de los logs en project.json.
fn persist_logs_tail(app: &AppHandle, project_dir: &Path, job_id: &str, logs: &[String]) {
    let start = logs.len().saturating_sub(MAX_PERSISTED_LOG_LINES);
    let tail: Vec<String> = logs[start..].to_vec();
    update_job_in_project(app, project_dir, job_id, |job| {
        job.logs = tail;
        job.updated_at = js_timestamp();
    });
}

/// Fuerza la emisión del último batch de logs pendientes para un job.
/// Debe llamarse al terminar/fallar el job para no perder el último burst.
pub fn flush_log_throttle(app: &AppHandle, job_id: &str) {
    LOG_THROTTLE.with(|cell| {
        let mut map = cell.borrow_mut();
        if let Some(entry) = map.get_mut(job_id) {
            if !entry.pending.is_empty() {
                let batch: Vec<String> = std::mem::take(&mut entry.pending);
                let combined = batch.join("\n");
                let _ = app.emit(
                    "training:log",
                    serde_json::json!({
                        "jobId": job_id,
                        "message": combined,
                    }),
                );
            }
            map.remove(job_id);
        }
    });
}

/// Lee `results.csv` de ultralytics y reconstruye `metrics_history`.
/// Devuelve `None` si no hay csv o no se puede parsear.
fn hydrate_history_from_results_csv(result_dir: &Path) -> Option<Vec<serde_json::Value>> {
    let csv_path = result_dir.join("results.csv");
    let content = std::fs::read_to_string(&csv_path).ok()?;
    let mut lines = content.lines();
    let header = lines.next()?;
    let cols: Vec<&str> = header.split(',').map(|s| s.trim()).collect();
    let idx = |name: &str| cols.iter().position(|c| *c == name);
    let i_epoch = idx("epoch")?;
    let i_p = idx("metrics/precision(B)");
    let i_r = idx("metrics/recall(B)");
    let i_m50 = idx("metrics/mAP50(B)");
    let i_m5095 = idx("metrics/mAP50-95(B)");
    let i_box = idx("train/box_loss");
    let i_cls = idx("train/cls_loss");
    let i_dfl = idx("train/dfl_loss");
    let mut out: Vec<serde_json::Value> = Vec::new();
    for line in lines {
        let parts: Vec<&str> = line.split(',').map(|s| s.trim()).collect();
        if parts.len() <= i_epoch {
            continue;
        }
        let epoch: u64 = match parts[i_epoch].parse() {
            Ok(v) => v,
            Err(_) => continue,
        };
        let get = |i: Option<usize>| -> Option<f64> {
            i.and_then(|i| parts.get(i)).and_then(|s| s.parse().ok())
        };
        let mut m = serde_json::Map::new();
        if let Some(v) = get(i_p) {
            m.insert("precision".into(), v.into());
        }
        if let Some(v) = get(i_r) {
            m.insert("recall".into(), v.into());
        }
        if let Some(v) = get(i_m50) {
            m.insert("mAP50".into(), v.into());
        }
        if let Some(v) = get(i_m5095) {
            m.insert("mAP50_95".into(), v.into());
        }
        if let Some(v) = get(i_box) {
            m.insert("boxLoss".into(), v.into());
        }
        if let Some(v) = get(i_cls) {
            m.insert("clsLoss".into(), v.into());
        }
        if let Some(v) = get(i_dfl) {
            m.insert("dflLoss".into(), v.into());
        }
        out.push(serde_json::json!({
            "epoch": epoch,
            "metrics": serde_json::Value::Object(m),
            "ts": 0.0,
            "fromCsv": true,
        }));
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Devuelve `true` solo si el evento era `completed` (el job ya quedó marcado
/// como completado y no requiere fallback al cerrar el proceso).
fn handle_event(
    app: &AppHandle,
    job_id: &str,
    event: &serde_json::Value,
    project_dir: &Path,
) -> bool {
    let event_type = event["type"].as_str().unwrap_or("");

    match event_type {
        "epoch" => {
            let project_id = project_dir
                .file_name()
                .and_then(|s| s.to_str())
                .map(|s| s.to_string());
            let progress_event = TrainingProgressEvent {
                job_id: job_id.to_string(),
                project_id,
                epoch: event["epoch"].as_u64().unwrap_or(0) as u32,
                total_epochs: event["totalEpochs"].as_u64().unwrap_or(0) as u32,
                progress: event["progress"].as_f64().unwrap_or(0.0),
                metrics: parse_metrics(&event["metrics"]),
                phase: "training".to_string(),
            };

            let _ = app.emit("training:progress", &progress_event);

            // Actualizar progreso y métricas en project.json
            let progress = progress_event.progress;
            let metrics_json = serde_json::to_value(&progress_event.metrics).ok();

            let epoch_num = progress_event.epoch;
            let total_num = progress_event.total_epochs;
            update_job_in_project(app, project_dir, job_id, |job| {
                job.progress = progress;
                if let Some(m) = metrics_json {
                    // Append al historial (dedup por epoch: si reaparece, sustituye).
                    let entry = serde_json::json!({
                        "epoch": epoch_num,
                        "totalEpochs": total_num,
                        "metrics": &m,
                        "ts": js_timestamp(),
                    });
                    if let Some(idx) = job.metrics_history.iter().position(|e| {
                        e.get("epoch").and_then(|v| v.as_u64()) == Some(epoch_num as u64)
                    }) {
                        job.metrics_history[idx] = entry;
                    } else {
                        job.metrics_history.push(entry);
                    }
                    job.metrics = Some(m);
                }
                job.updated_at = js_timestamp();
            });
            crate::training::study_hooks::train_epoch(job_id, epoch_num);
            false
        }
        "completed" => {
            let result = TrainingResult {
                best_model_path: event["bestModelPath"].as_str().map(|s| s.to_string()),
                last_model_path: event["lastModelPath"].as_str().map(|s| s.to_string()),
                results_dir: event["resultsDir"].as_str().map(|s| s.to_string()),
                final_metrics: event.get("finalMetrics").and_then(parse_metrics),
                test_metrics: event.get("testMetrics").and_then(parse_metrics),
                exported_models: event["exportedModels"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|e| {
                                Some(ExportedModel {
                                    format: e["format"].as_str()?.to_string(),
                                    path: e["path"].as_str()?.to_string(),
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
            };

            // Asegurar que el último batch de logs del entrenamiento llegue al frontend.
            flush_log_throttle(app, job_id);

            let _ = app.emit(
                "training:completed",
                serde_json::json!({
                    "jobId": job_id,
                    "result": &result,
                }),
            );

            // Actualizar project.json
            let best = result.best_model_path.clone();
            let final_metrics = result.final_metrics.clone();
            let test_metrics = result.test_metrics.clone();
            update_job_in_project(app, project_dir, job_id, |job| {
                job.status = "completed".to_string();
                job.progress = 100.0;
                if let Some(best) = best {
                    job.best_model_path = Some(best);
                }
                if let Some(metrics) = final_metrics {
                    if let Ok(m) = serde_json::to_value(metrics) {
                        job.metrics = Some(m);
                    }
                }
                if let Some(metrics) = test_metrics {
                    if let Ok(m) = serde_json::to_value(metrics) {
                        job.test_metrics = Some(m);
                    }
                }
                job.updated_at = js_timestamp();
            });
            crate::training::study_hooks::train_finished(job_id, true, "none");
            true
        }
        _ => false,
    }
}

/// Fallback de finalización: el proceso salió con código 0 pero nunca emitió el
/// evento `completed` (evento perdido / JSON malformado / script terminó sin
/// emitirlo). Sin esto el job queda "training" zombie y al reiniciar se marca
/// "failed" pese a haber entrenado bien. Marca completed y localiza best.pt.
fn finalize_completed_fallback(app: &AppHandle, project_dir: &Path, job_id: &str) {
    flush_log_throttle(app, job_id);
    update_job_in_project(app, project_dir, job_id, |job| {
        // Solo si sigue en "training" (no pisar cancelled/failed).
        if job.status != "training" {
            return;
        }
        job.status = "completed".to_string();
        job.progress = 100.0;
        if job.best_model_path.is_none() {
            if let Some(rd) = job.result_dir.clone() {
                let best = PathBuf::from(rd).join("weights").join("best.pt");
                if best.exists() {
                    job.best_model_path = Some(best.to_string_lossy().to_string());
                }
            }
        }
        job.updated_at = js_timestamp();
    });
    let _ = app.emit(
        "training:completed",
        serde_json::json!({
            "jobId": job_id,
            "result": serde_json::Value::Null,
        }),
    );
    crate::training::study_hooks::train_finished(job_id, true, "none");
}

fn parse_metrics(v: &serde_json::Value) -> Option<TrainingEpochMetrics> {
    if v.is_null() || !v.is_object() {
        return None;
    }
    Some(TrainingEpochMetrics {
        train_loss: v["trainLoss"].as_f64(),
        val_loss: v["valLoss"].as_f64(),
        box_loss: v["boxLoss"].as_f64(),
        cls_loss: v["clsLoss"].as_f64(),
        dfl_loss: v["dflLoss"].as_f64(),
        precision: v["precision"].as_f64(),
        recall: v["recall"].as_f64(),
        map50: v["mAP50"].as_f64(),
        map50_95: v["mAP50_95"].as_f64(),
        lr: v["lr"].as_f64(),
        mean_iou: v["meanIoU"].as_f64(),
        mean_accuracy: v["meanAccuracy"].as_f64(),
        dice_loss: v["diceLoss"].as_f64(),
        seg_loss: v["segLoss"].as_f64(),
        mask_ap: v["maskAP"].as_f64(),
        keypoint_ap: v["keypointAP"].as_f64(),
        accuracy: v["accuracy"].as_f64(),
        f1_score: v["f1Score"].as_f64(),
        mae: v["mae"].as_f64(),
        rmse: v["rmse"].as_f64(),
        auc_roc: v["aucRoc"].as_f64(),
        silhouette_score: v["silhouetteScore"].as_f64(),
        r2_score: v["r2Score"].as_f64(),
        mse: v["mse"].as_f64(),
        roc_auc: v["rocAuc"].as_f64(),
    })
}

/// Lanza el thread monitor de un proceso de training: drena stdout (logs +
/// eventos), drena stderr en su propio thread (evita deadlock por pipe lleno),
/// y al cerrar el proceso resuelve el estado final del job.
fn spawn_monitor_thread(
    app: AppHandle,
    processes: Arc<Mutex<HashMap<String, Child>>>,
    project_dir: PathBuf,
    job_id: String,
    stdout: Option<std::process::ChildStdout>,
    stderr: Option<std::process::ChildStderr>,
) {
    // Drenar stderr concurrentemente: tqdm/ultralytics escriben las progress-bars
    // a stderr y, si no se vacía el pipe, el SO bloquea al proceso Python al
    // llenarse el buffer (~64KB) → training colgado. Lo leemos en su propio thread.
    let stderr_buf = Arc::new(Mutex::new(Vec::<String>::new()));
    let stderr_handle = stderr.map(|stderr| {
        let buf = stderr_buf.clone();
        std::thread::spawn(move || {
            let reader = BufReader::new(stderr);
            for line in reader.lines().map_while(Result::ok) {
                if let Ok(mut b) = buf.lock() {
                    b.push(line);
                }
            }
        })
    });

    std::thread::spawn(move || {
        let mut logs: Vec<String> = Vec::new();
        let mut completed_seen = false;
        let mut last_persist = Instant::now();

        if let Some(stdout) = stdout {
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                if process_log_line(&app, &job_id, &line, &mut logs, &project_dir) {
                    completed_seen = true;
                }
                // Persistir por tiempo (≥2s), no por línea: corta el O(n²) de
                // reescribir project.json en cada burst de logs.
                if last_persist.elapsed() >= std::time::Duration::from_secs(2) {
                    persist_logs_tail(&app, &project_dir, &job_id, &logs);
                    last_persist = Instant::now();
                }
                // Acotar RAM: no retener un historial ilimitado en memoria.
                if logs.len() > MAX_PERSISTED_LOG_LINES * 2 {
                    let drain_to = logs.len() - MAX_PERSISTED_LOG_LINES;
                    logs.drain(0..drain_to);
                }
            }
        }

        {
            let mut procs = processes.lock().unwrap();
            if let Some(mut child) = procs.remove(&job_id) {
                let status = child.wait();
                let success = status.map(|s| s.success()).unwrap_or(false);

                // Esperar el drain de stderr antes de leer su buffer.
                if let Some(h) = stderr_handle {
                    let _ = h.join();
                }

                if success {
                    // Proceso OK pero sin evento `completed` → finalizar igual
                    // para no dejar el job "training" zombie.
                    if !completed_seen {
                        finalize_completed_fallback(&app, &project_dir, &job_id);
                    }
                } else {
                    let error_msg = stderr_buf.lock().map(|b| b.join("\n")).unwrap_or_default();
                    flush_log_throttle(&app, &job_id);
                    let _ = app.emit(
                        "training:error",
                        serde_json::json!({
                            "jobId": &job_id,
                            "error": error_msg,
                        }),
                    );
                    update_job_in_project(&app, &project_dir, &job_id, |job| {
                        job.status = "failed".to_string();
                        job.updated_at = js_timestamp();
                    });
                    crate::training::study_hooks::train_finished(
                        &job_id,
                        false,
                        crate::training::study_hooks::classify_error(&error_msg),
                    );
                }
            }
        }

        // Guardar logs finales (tail acotado)
        persist_logs_tail(&app, &project_dir, &job_id, &logs);
    });
}

/// Actualiza un training job desde un thread del runner.
/// Rutea por el cache de `AppState` (`with_project_mut`) en vez de escribir a
/// disco directo, para no dejar el cache en memoria stale (lost-update entre
/// thread y comandos). `project_dir` se usa solo para derivar el `project_id`.
fn update_job_in_project<F>(app: &AppHandle, project_dir: &Path, job_id: &str, f: F)
where
    F: FnOnce(&mut crate::store::project_file::TrainingJobEntry),
{
    let project_id = match project_dir.file_name().and_then(|s| s.to_str()) {
        Some(s) => s.to_string(),
        None => return,
    };
    let state = app.state::<AppState>();
    let mut terminal: Option<(String, bool)> = None;
    let _ = state.with_project_mut(&project_id, |pf| {
        if let Some(job) = pf.training_jobs.iter_mut().find(|j| j.id == job_id) {
            let antes = job.status.clone();
            f(job);
            // El fin de un entrenamiento entra en la auditoría desde aquí, que es
            // el único sitio por el que pasan todos los caminos —éxito, fallo,
            // cancelación y el rescate del proceso que salió bien sin avisar—.
            // Instrumentar cada uno por separado dejaría alguno fuera, y un
            // registro con huecos no sirve para el contrato de modelo.
            if job.status != antes && matches!(job.status.as_str(), "completed" | "failed") {
                terminal = Some((job.status.clone(), job.best_model_path.is_some()));
            }
        }
    });

    if let Some((status, hay_modelo)) = terminal {
        crate::audit::record_quiet(
            project_dir,
            &project_id,
            crate::audit::events::TRAINING_FINISHED,
            serde_json::json!({
                "job_id": job_id,
                "status": status,
                "has_model": hay_modelo,
            }),
        );
    }
}

fn js_timestamp() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as f64
}
