use std::path::PathBuf;

use crate::store::io;
use crate::store::project_file::{
    AnnotationEntry, ClassDef, P2pDownloadStatus, ProjectFile, SplitPolicy,
};
use crate::store::state::AppState;

use super::project_file::ImageEntry;

/// Qué política de partición se puede declarar.
///
/// Es función libre y no un método para poder probarla sin montar un `AppState`:
/// lo que hay que verificar es la regla, no el almacenamiento.
pub fn validate_split_policy(p: &SplitPolicy) -> Result<(), String> {
    match p.unit.as_str() {
        "auto" | "subject" | "video" | "item" => {}
        otra => return Err(format!("Unidad de partición no soportada: {}", otra)),
    }
    for (nombre, valor) in [("valSplit", p.val_split), ("testSplit", p.test_split)] {
        if let Some(v) = valor {
            if !(0.0..=0.9).contains(&v) {
                return Err(format!("{} fuera de rango (0 a 0.9): {}", nombre, v));
            }
        }
    }
    if p.val_split.unwrap_or(0.0) + p.test_split.unwrap_or(0.0) >= 1.0 {
        return Err("val + test no deja nada para entrenar".to_string());
    }
    Ok(())
}

/// Timestamp compatible con JS Date.now()
fn js_timestamp() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as f64
}

/// Proyecto resumido para listado (sin cargar imágenes, videos, etc.)
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ProjectSummary {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub project_type: String,
    pub classes: Vec<ClassDef>,
    pub metadata: ProjectMetadata,
    #[serde(rename = "imageCount")]
    pub image_count: usize,
    #[serde(rename = "p2pDownload", skip_serializing_if = "Option::is_none")]
    pub p2p_download: Option<P2pDownloadStatus>,
    #[serde(rename = "hasP2pConfig")]
    pub has_p2p_config: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(rename = "inferenceModelCount")]
    pub inference_model_count: usize,
    #[serde(rename = "imageFormat")]
    pub image_format: String,
    #[serde(rename = "webpQualityPreset")]
    pub webp_quality_preset: String,
    /// Cifrado y todavía cerrado. La interfaz lo usa para pedir la frase antes
    /// de abrirlo, y para no enseñar los huecos de un proyecto que no ha podido
    /// leer como si estuviera vacío.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub locked: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ProjectMetadata {
    pub created: f64,
    pub updated: f64,
    pub version: String,
}

/// Uso de una clase en el proyecto. Ver `AppState::class_usage`.
#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ClassUsage {
    pub annotations: usize,
    pub tracks: usize,
    pub audio: usize,
    pub timeseries: usize,
}

impl AppState {
    pub fn create_project(
        &self,
        name: &str,
        project_type: &str,
        classes: &[ClassDef],
        image_format: Option<&str>,
    ) -> Result<String, String> {
        let image_format = match image_format.unwrap_or("jpg") {
            "jpg" | "webp" => image_format.unwrap_or("jpg").to_string(),
            other => return Err(format!("Formato de imagen no soportado: {}", other)),
        };
        let projects_dir = self.projects_dir()?;
        let id = uuid::Uuid::new_v4().to_string();
        let project_dir = projects_dir.join(&id);

        // Crear carpeta del proyecto con subdirectorios
        std::fs::create_dir_all(project_dir.join("images"))
            .map_err(|e| format!("Error creando directorio images: {}", e))?;
        std::fs::create_dir_all(project_dir.join("thumbnails"))
            .map_err(|e| format!("Error creando directorio thumbnails: {}", e))?;
        std::fs::create_dir_all(project_dir.join("videos"))
            .map_err(|e| format!("Error creando directorio videos: {}", e))?;

        let now = js_timestamp();
        let project = ProjectFile {
            version: crate::store::project_file::CURRENT_VERSION,
            id: id.clone(),
            name: name.to_string(),
            project_type: project_type.to_string(),
            classes: classes.to_vec(),
            created: now,
            updated: now,
            images: vec![],
            timeseries: vec![],
            videos: vec![],
            training_jobs: vec![],
            tabular_data: vec![],
            audio: vec![],
            p2p: None,
            p2p_download: None,
            inference_models: vec![],
            folder: None,
            tts_sentences: vec![],
            image_format,
            webp_quality_preset: "high".to_string(),
            split_policy: None,
            study_protocol: None,
            augmentation: None,
            domain: None,
        };

        io::write_project(&project_dir, &project)?;

        // Insertar en cache
        self.insert_into_cache(&id, project, project_dir);

        log::info!("Proyecto creado: {} ({})", name, id);
        Ok(id)
    }

    pub fn list_projects(&self) -> Result<Vec<ProjectSummary>, String> {
        let projects_dir = self.projects_dir()?;
        if !projects_dir.exists() {
            return Ok(vec![]);
        }

        let mut summaries = Vec::new();

        let entries = std::fs::read_dir(&projects_dir)
            .map_err(|e| format!("Error leyendo directorio de proyectos: {}", e))?;

        // Snapshot del cache de summaries para evitar mantener el lock durante el I/O.
        let mut cache_lock = self.summary_cache.lock().map_err(|e| e.to_string())?;

        for entry in entries {
            let entry = match entry {
                Ok(e) => e,
                Err(_) => continue,
            };
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let project_json = path.join("project.json");
            let metadata = match std::fs::metadata(&project_json) {
                Ok(m) => m,
                Err(_) => continue,
            };
            let mtime = metadata.modified().unwrap_or(std::time::UNIX_EPOCH);

            // Cache hit: mismo mtime → reutilizar summary ya parseado
            let summary_raw = if let Some(cached) = cache_lock.get(&project_json) {
                if cached.mtime == mtime {
                    cached.summary.clone()
                } else {
                    match io::read_project_summary(&path) {
                        Ok(s) => {
                            cache_lock.insert(
                                project_json.clone(),
                                super::state::CachedSummary {
                                    mtime,
                                    summary: s.clone(),
                                },
                            );
                            s
                        }
                        Err(e) => {
                            log::warn!("Error leyendo summary en {:?}: {}", path, e);
                            continue;
                        }
                    }
                }
            } else {
                match io::read_project_summary(&path) {
                    Ok(s) => {
                        cache_lock.insert(
                            project_json.clone(),
                            super::state::CachedSummary {
                                mtime,
                                summary: s.clone(),
                            },
                        );
                        s
                    }
                    Err(e) => {
                        log::warn!("Error leyendo summary en {:?}: {}", path, e);
                        continue;
                    }
                }
            };

            summaries.push(ProjectSummary {
                id: summary_raw.id,
                name: summary_raw.name,
                project_type: summary_raw.project_type,
                classes: summary_raw.classes,
                image_count: summary_raw.images.0,
                metadata: ProjectMetadata {
                    created: summary_raw.created,
                    updated: summary_raw.updated,
                    version: format!("{}", summary_raw.version),
                },
                p2p_download: summary_raw.p2p_download,
                has_p2p_config: summary_raw.p2p.is_some(),
                folder: summary_raw.folder,
                inference_model_count: summary_raw.inference_models.0,
                image_format: summary_raw.image_format,
                webp_quality_preset: summary_raw.webp_quality_preset,
                locked: summary_raw.locked,
            });
        }

        summaries.sort_by(|a, b| {
            b.metadata
                .created
                .partial_cmp(&a.metadata.created)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        Ok(summaries)
    }

    pub fn get_project(&self, project_id: &str) -> Result<Option<ProjectSummary>, String> {
        let project_dir = self.project_dir(project_id)?;
        if !project_dir.join("project.json").exists() {
            return Ok(None);
        }
        // Un proyecto cifrado y cerrado existe, pero no se puede leer. Devolver
        // su tarjeta mínima en vez de un error deja que la pantalla lo muestre
        // con su candado en lugar de decir que no existe.
        if crate::crypto::sesion::esta_bloqueado(&project_dir) {
            let raw = crate::store::io::read_project_summary(&project_dir)?;
            return Ok(Some(ProjectSummary {
                id: raw.id,
                name: raw.name,
                project_type: raw.project_type,
                classes: Vec::new(),
                image_count: 0,
                metadata: ProjectMetadata {
                    created: raw.created,
                    updated: raw.updated,
                    version: format!("{}", raw.version),
                },
                p2p_download: None,
                has_p2p_config: false,
                folder: None,
                inference_model_count: 0,
                image_format: raw.image_format,
                webp_quality_preset: raw.webp_quality_preset,
                locked: true,
            }));
        }

        self.with_project(project_id, |pf| ProjectSummary {
            id: pf.id.clone(),
            name: pf.name.clone(),
            project_type: pf.project_type.clone(),
            classes: pf.classes.clone(),
            image_count: pf.images.len(),
            metadata: ProjectMetadata {
                created: pf.created,
                updated: pf.updated,
                version: format!("{}", pf.version),
            },
            p2p_download: pf.p2p_download.clone(),
            has_p2p_config: pf.p2p.is_some(),
            folder: pf.folder.clone(),
            inference_model_count: pf.inference_models.len(),
            image_format: pf.image_format.clone(),
            webp_quality_preset: pf.webp_quality_preset.clone(),
            locked: false,
        })
        .map(Some)
    }

    pub fn update_project_image_format(
        &self,
        project_id: &str,
        format: &str,
    ) -> Result<(), String> {
        if format != "jpg" && format != "webp" {
            return Err(format!("Formato de imagen no soportado: {}", format));
        }
        self.with_project_mut(project_id, |pf| {
            pf.image_format = format.to_string();
            pf.updated = js_timestamp();
        })
    }

    pub fn update_project_webp_preset(&self, project_id: &str, preset: &str) -> Result<(), String> {
        match preset {
            "lossless" | "max" | "high" | "balanced" | "fast" => {}
            _ => return Err(format!("Preset WebP no soportado: {}", preset)),
        }
        self.with_project_mut(project_id, |pf| {
            pf.webp_quality_preset = preset.to_string();
            pf.updated = js_timestamp();
        })
    }

    /// Deja constancia de un cambio en el registro de auditoría del proyecto.
    ///
    /// Silencioso a propósito: el registro no puede tumbar la operación que
    /// describe. Si el disco falla se pierde la constancia, no el cambio — y el
    /// verificador lo delata después, porque `seq` salta.
    pub fn audit(&self, project_id: &str, event: &str, payload: serde_json::Value) {
        match self.project_dir(project_id) {
            Ok(dir) => crate::audit::record_quiet(&dir, project_id, event, payload),
            Err(e) => log::warn!("audit: sin directorio para {}: {}", project_id, e),
        }
    }

    /// Política de partición declarada, o la de siempre si el proyecto no declaró
    /// ninguna. Devuelve un valor siempre: la UI muestra lo que rige, no un hueco.
    pub fn get_split_policy(&self, project_id: &str) -> Result<SplitPolicy, String> {
        self.with_project(project_id, |pf| pf.split_policy.clone().unwrap_or_default())
    }

    /// Declara la política de partición. `None` la retira y vuelve a lo de siempre.
    pub fn set_split_policy(
        &self,
        project_id: &str,
        policy: Option<SplitPolicy>,
    ) -> Result<(), String> {
        if let Some(p) = policy.as_ref() {
            validate_split_policy(p)?;
        }
        let resumen = policy.as_ref().map(|p| {
            serde_json::json!({
                "unit": p.unit,
                "val_split": p.val_split,
                "test_split": p.test_split,
                "seed": p.seed.map(|s| s.to_string()),
                "require_test": p.require_test,
            })
        });
        self.with_project_mut(project_id, |pf| {
            pf.split_policy = policy;
            pf.updated = js_timestamp();
        })?;
        // Cómo se reparte el corpus decide qué significan las métricas: el cambio
        // es parte de la historia del proyecto, no una preferencia de pantalla.
        self.audit(
            project_id,
            crate::audit::events::SPLIT_POLICY_CHANGED,
            serde_json::json!({ "policy": resumen }),
        );
        Ok(())
    }

    /// El plan de augmentación declarado, o el de por defecto —apagado— cuando
    /// el proyecto no declaró ninguno.
    pub fn get_augmentation_plan(
        &self,
        project_id: &str,
    ) -> Result<crate::augment::plan::AugmentationPlan, String> {
        self.with_project(project_id, |pf| pf.augmentation.clone().unwrap_or_default())
    }

    /// Declara el plan de augmentación. `None` lo retira.
    pub fn set_augmentation_plan(
        &self,
        project_id: &str,
        plan: Option<crate::augment::plan::AugmentationPlan>,
    ) -> Result<(), String> {
        if let Some(p) = plan.as_ref() {
            p.validar()?;
        }
        let resumen = plan.as_ref().map(|p| {
            serde_json::json!({
                "enabled": p.enabled,
                "factor": p.factor,
                "balance": p.balance,
                "transforms": p.transforms.iter().map(|t| t.id()).collect::<Vec<_>>(),
                "tiling": p.tiling,
                "seed": p.seed.map(|s| s.to_string()),
                "min_visibility": p.min_visibility,
            })
        });
        self.with_project_mut(project_id, |pf| {
            pf.augmentation = plan;
            pf.updated = js_timestamp();
        })?;
        self.audit(
            project_id,
            crate::audit::events::AUGMENTATION_PLAN_CHANGED,
            serde_json::json!({ "plan": resumen }),
        );
        Ok(())
    }

    pub fn set_project_folder(
        &self,
        project_id: &str,
        folder: Option<String>,
    ) -> Result<(), String> {
        self.with_project_mut(project_id, |pf| {
            pf.folder = folder;
        })
    }

    /// Cuánto hay etiquetado con cada clase: anotaciones de imagen (incluidas
    /// las capas de lectura), tracks de vídeo, audios y eventos, y anotaciones de
    /// series. Es lo que se pierde al borrar la clase, y el diálogo lo enseña
    /// antes de guardar.
    pub fn class_usage(
        &self,
        project_id: &str,
    ) -> Result<std::collections::HashMap<i64, ClassUsage>, String> {
        self.with_project(project_id, |pf| {
            let mut uso: std::collections::HashMap<i64, ClassUsage> = Default::default();
            for img in &pf.images {
                for ann in &img.annotations {
                    uso.entry(ann.class_id).or_default().annotations += 1;
                }
                for ann in img.readings.iter().flat_map(|r| r.annotations.iter()) {
                    uso.entry(ann.class_id).or_default().annotations += 1;
                }
            }
            for tr in pf.videos.iter().flat_map(|v| v.tracks.iter()) {
                uso.entry(tr.class_id).or_default().tracks += 1;
            }
            for a in &pf.audio {
                if let Some(cid) = a.class_id {
                    uso.entry(cid).or_default().audio += 1;
                }
                for ev in &a.events {
                    uso.entry(ev.class_id).or_default().audio += 1;
                }
            }
            for ann in pf.timeseries.iter().flat_map(|t| t.annotations.iter()) {
                if let Some(cid) = ann.class_id {
                    uso.entry(cid).or_default().timeseries += 1;
                }
            }
            uso
        })
    }

    /// Guarda las clases con renumeración de IDs por posición y remapeo de referencias.
    /// El array de entrada define el nuevo orden; las IDs se reasignan 0..N-1.
    /// Las anotaciones, tracks, eventos, etc., que referencian una clase existente se remapean.
    /// Las clases eliminadas dejan anotaciones huérfanas que son removidas.
    pub fn save_classes(&self, project_id: &str, classes: Vec<ClassDef>) -> Result<(), String> {
        let antes: Vec<String> = self.with_project(project_id, |pf| {
            pf.classes.iter().map(|c| c.name.clone()).collect()
        })?;
        let despues: Vec<String> = classes.iter().map(|c| c.name.clone()).collect();

        self.with_project_mut(project_id, |pf| {
            // Mapa old_id → new_id (solo para clases que existían antes)
            let existing_ids: std::collections::HashSet<i64> =
                pf.classes.iter().map(|c| c.id).collect();
            let mut id_map: std::collections::HashMap<i64, i64> = std::collections::HashMap::new();
            for (new_idx, cls) in classes.iter().enumerate() {
                if existing_ids.contains(&cls.id) {
                    id_map.insert(cls.id, new_idx as i64);
                }
            }

            // Reescribir clases con IDs = posición
            pf.classes = classes
                .into_iter()
                .enumerate()
                .map(|(i, c)| ClassDef {
                    id: i as i64,
                    name: c.name,
                    color: c.color,
                    description: c.description,
                })
                .collect();

            // Remapear anotaciones de imágenes (descartar huérfanas)
            let remapear = |anns: &mut Vec<AnnotationEntry>| {
                anns.retain_mut(|ann| match id_map.get(&ann.class_id) {
                    Some(&new_id) => {
                        ann.class_id = new_id;
                        true
                    }
                    None => false,
                });
            };
            for img in pf.images.iter_mut() {
                let tenia = !img.annotations.is_empty();
                remapear(&mut img.annotations);
                // Las capas de cada lector y las etiquetas rechazadas llevan el
                // mismo `class_id` que la capa consolidada. Sin remapearlas, tras
                // reordenar o borrar una clase el acuerdo entre evaluadores se
                // calculaba contra clases que ya eran otras.
                for lectura in img.readings.iter_mut() {
                    remapear(&mut lectura.annotations);
                }
                img.rejected.retain_mut(|r| match id_map.get(&r.class_id) {
                    Some(&new_id) => {
                        r.class_id = new_id;
                        true
                    }
                    None => false,
                });
                // Si el borrado se llevó todas las anotaciones, la imagen vuelve
                // a estar pendiente: "anotada" y vacía descuadra la galería, los
                // filtros y el reparto de trabajo.
                if tenia && img.annotations.is_empty() && !img.is_background {
                    img.status = "pending".to_string();
                    img.annotated = None;
                }
                // Predicciones no referencian project class_id directamente; se omiten.
            }

            // Remapear tracks de video
            for vid in pf.videos.iter_mut() {
                vid.tracks.retain_mut(|tr| match id_map.get(&tr.class_id) {
                    Some(&new_id) => {
                        tr.class_id = new_id;
                        true
                    }
                    None => false,
                });
            }

            // Remapear audio
            for a in pf.audio.iter_mut() {
                if let Some(cid) = a.class_id {
                    a.class_id = id_map.get(&cid).copied();
                }
                a.events.retain_mut(|ev| match id_map.get(&ev.class_id) {
                    Some(&new_id) => {
                        ev.class_id = new_id;
                        true
                    }
                    None => false,
                });
            }

            // Remapear anotaciones de series temporales
            for ts in pf.timeseries.iter_mut() {
                ts.annotations.retain_mut(|ann| match ann.class_id {
                    Some(cid) => match id_map.get(&cid) {
                        Some(&new_id) => {
                            ann.class_id = Some(new_id);
                            true
                        }
                        None => false,
                    },
                    None => true,
                });
                // Si el remapeo se llevó todas las anotaciones, la serie vuelve a
                // estar pendiente: dejarla como "annotated" descuadra el recuento
                // de la galería.
                if ts.annotations.is_empty() {
                    ts.status = "pending".to_string();
                    ts.annotated = None;
                }
            }

            // Remapear mapeos de modelos de inferencia (projectClassId se almacena como string)
            for model in pf.inference_models.iter_mut() {
                for m in model.class_mapping.iter_mut() {
                    if let Some(s) = m.project_class_id.as_ref() {
                        if let Ok(old) = s.parse::<i64>() {
                            m.project_class_id = id_map.get(&old).map(|v| v.to_string());
                        }
                    }
                }
            }

            pf.updated = js_timestamp();
        })?;

        // Redefinir las clases cambia lo que significan las etiquetas ya puestas:
        // el índice de clase es la posición, así que reordenarlas tampoco es
        // cosmético. Sin esto, un dataset exportado antes y otro después parecen
        // el mismo y no lo son.
        if antes != despues {
            self.audit(
                project_id,
                crate::audit::events::CLASSES_CHANGED,
                serde_json::json!({ "before": antes, "after": despues }),
            );
        }
        Ok(())
    }

    pub fn update_project(
        &self,
        project_id: &str,
        name: Option<&str>,
        project_type: Option<&str>,
        classes: Option<&[ClassDef]>,
    ) -> Result<(), String> {
        self.with_project_mut(project_id, |pf| {
            if let Some(n) = name {
                pf.name = n.to_string();
            }
            if let Some(t) = project_type {
                pf.project_type = t.to_string();
            }
            if let Some(c) = classes {
                pf.classes = c.to_vec();
            }
            pf.updated = js_timestamp();
        })
    }

    pub fn delete_project(&self, project_id: &str) -> Result<(), String> {
        // Flush y evictar del cache primero
        self.evict_from_cache(project_id);

        let project_dir = self.project_dir(project_id)?;
        // Soltar el registro de auditoría antes de borrar la carpeta: dejar el
        // archivo abierto sobre una ruta que ya no existe haría que el siguiente
        // proyecto que reutilizara el id escribiera en el vacío.
        crate::audit::log::close(&project_dir);
        if project_dir.exists() {
            std::fs::remove_dir_all(&project_dir)
                .map_err(|e| format!("Error eliminando proyecto: {}", e))?;
        }
        Ok(())
    }

    // ─── Helpers ────────────────────────────────────────────────────────────

    /// Lee project.json via cache, aplica closure de solo lectura
    pub fn with_project<F, R>(&self, project_id: &str, f: F) -> Result<R, String>
    where
        F: FnOnce(&ProjectFile) -> R,
    {
        self.load_into_cache(project_id)?;
        let cache = self.cache.lock().map_err(|e| e.to_string())?;
        let cached = cache
            .get(project_id)
            .ok_or_else(|| format!("Proyecto {} no encontrado en cache", project_id))?;
        Ok(f(&cached.data))
    }

    /// Lee, modifica project.json en cache y escribe a disco
    pub fn with_project_mut<F>(&self, project_id: &str, f: F) -> Result<(), String>
    where
        F: FnOnce(&mut ProjectFile),
    {
        self.load_into_cache(project_id)?;
        {
            let mut cache = self.cache.lock().map_err(|e| e.to_string())?;
            let cached = cache
                .get_mut(project_id)
                .ok_or_else(|| format!("Proyecto {} no encontrado en cache", project_id))?;
            f(&mut cached.data);
            cached.dirty = true;
        }
        // Flush inmediato para garantizar persistencia
        self.flush_project(project_id)?;
        Ok(())
    }

    /// Lee, modifica project.json en cache, retorna valor, y escribe a disco
    pub fn with_project_mut_ret<F, R>(&self, project_id: &str, f: F) -> Result<R, String>
    where
        F: FnOnce(&mut ProjectFile) -> R,
    {
        self.load_into_cache(project_id)?;
        let result;
        {
            let mut cache = self.cache.lock().map_err(|e| e.to_string())?;
            let cached = cache
                .get_mut(project_id)
                .ok_or_else(|| format!("Proyecto {} no encontrado en cache", project_id))?;
            result = f(&mut cached.data);
            cached.dirty = true;
        }
        self.flush_project(project_id)?;
        Ok(result)
    }

    /// Directorio de imágenes de un proyecto
    pub fn project_images_dir(&self, project_id: &str) -> Result<PathBuf, String> {
        Ok(self.project_dir(project_id)?.join("images"))
    }

    /// Directorio de thumbnails de un proyecto
    pub fn project_thumbnails_dir(&self, project_id: &str) -> Result<PathBuf, String> {
        Ok(self.project_dir(project_id)?.join("thumbnails"))
    }

    /// Directorio de videos de un proyecto
    pub fn project_videos_dir(&self, project_id: &str) -> Result<PathBuf, String> {
        Ok(self.project_dir(project_id)?.join("videos"))
    }

    /// Busca una imagen por ID dentro de un proyecto, retorna su ruta en disco
    pub fn get_image_file_path(&self, project_id: &str, image_id: &str) -> Result<PathBuf, String> {
        let file = self.with_project(project_id, |pf| {
            pf.images
                .iter()
                .find(|i| i.id == image_id)
                .map(|i| i.file.clone())
        })?;
        let file = file.ok_or_else(|| format!("Imagen {} no encontrada", image_id))?;
        let images_dir = self.project_dir(project_id)?.join("images");
        let path = crate::store::safe_path::safe_join(&images_dir, &file)?;
        if !path.exists() {
            return Err(format!("Archivo de imagen no encontrado: {:?}", path));
        }
        Ok(path)
    }

    /// Lee el ProjectFile completo de un proyecto (copia desde cache)
    pub fn read_project_file(&self, project_id: &str) -> Result<ProjectFile, String> {
        self.with_project(project_id, |pf| pf.clone())
    }

    /// Obtiene una imagen por su ID
    #[allow(dead_code)]
    pub fn get_image_entry(
        &self,
        project_id: &str,
        image_id: &str,
    ) -> Result<Option<ImageEntry>, String> {
        self.with_project(project_id, |pf| {
            pf.images.iter().find(|i| i.id == image_id).cloned()
        })
    }
}
