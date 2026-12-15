pub mod coco;
pub mod csv_import;
pub mod folders_by_class;
pub mod format_detector;
pub mod merge;
pub mod pascal_voc;
pub mod tix;
pub mod unet_masks;
pub mod yolo;

use crate::store::project_file::{AnnotationEntry, ClassDef};
use crate::store::AppState;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectionResult {
    pub format: String,
    pub project_type: String,
    pub confidence: f64,
    pub class_count: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportStats {
    pub images_count: usize,
    pub classes_count: usize,
    pub annotations_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportResult {
    pub project_id: String,
    pub stats: ImportStats,
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// Resultado interno de un importador: clases + datos de imágenes.
pub struct ImportData {
    pub classes: Vec<ClassDef>,
    pub images: Vec<ImageImportData>,
    /// Lo que se descartó al leer (imágenes ilegibles, anotaciones inválidas).
    /// Se le enseña al usuario: un dataset importado a medias sin decirlo es peor
    /// que uno que falla.
    pub warnings: Vec<String>,
    /// Tipo de proyecto que el importador dedujo al leer los datos, cuando sabe
    /// más que el detector (que solo mira nombres de archivo y una muestra).
    pub project_type: Option<String>,
}

pub struct ImageImportData {
    pub name: String,
    pub data: Vec<u8>,
    #[allow(dead_code)]
    pub width: u32,
    #[allow(dead_code)]
    pub height: u32,
    pub annotations: Vec<AnnotationEntry>,
}

/// Colores por defecto para clases
const DEFAULT_COLORS: &[&str] = &[
    "#FF6B6B", "#4ECDC4", "#45B7D1", "#FFA07A", "#98D8C8", "#F7DC6F", "#BB8FCE", "#85C1E2",
    "#F8B88B", "#82E0AA",
];

pub fn generate_color(index: usize) -> String {
    DEFAULT_COLORS[index % DEFAULT_COLORS.len()].to_string()
}

pub fn create_class(id: i64, name: &str, color: Option<&str>) -> ClassDef {
    ClassDef {
        id,
        name: name.to_string(),
        color: color
            .map(|c| c.to_string())
            .unwrap_or_else(|| generate_color(id as usize)),
        description: None,
    }
}

pub fn create_annotation(
    class_id: i64,
    ann_type: &str,
    data: serde_json::Value,
) -> AnnotationEntry {
    AnnotationEntry {
        id: uuid::Uuid::new_v4().to_string(),
        annotation_type: ann_type.to_string(),
        class_id,
        data,
        source: "user".to_string(),
        confidence: None,
        model_class_name: None,
        created_by: None,
        track_id: None,
        // Viene de un archivo externo: no es ni trazado a mano aquí ni sugerido
        // por un modelo del proyecto, y mezclarlo con lo manual borraría de dónde
        // salió el corpus.
        origin: Some("import".to_string()),
        model_id: None,
        review: None,
        reviewed_by: None,
        reviewed_at: None,
        created_at: Some(crate::store::images::js_timestamp_pub()),
        updated_at: None,
    }
}

/// Detectar formato de un archivo ZIP.
pub fn detect_format(file_path: &str) -> Result<DetectionResult, String> {
    let file =
        std::fs::File::open(file_path).map_err(|e| format!("Error abriendo archivo: {}", e))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("Error leyendo ZIP: {}", e))?;

    format_detector::detect(&mut archive)
}

/// Importar un dataset completo desde un archivo ZIP.
pub fn import_dataset(
    state: &AppState,
    file_path: &str,
    project_name: &str,
    app_handle: &tauri::AppHandle,
) -> Result<ImportResult, String> {
    use tauri::Emitter;

    let emit_phase = |phase: &str, percentage: f64, current: usize, total: usize| {
        let _ = app_handle.emit(
            "import:progress",
            serde_json::json!({
                "phase": phase,
                "percentage": percentage,
                "current": current,
                "total": total,
            }),
        );
    };

    // Detectar formato
    emit_phase("detecting", 5.0, 0, 0);
    let detection = detect_format(file_path)?;

    // Abrir ZIP
    emit_phase("parsing", 15.0, 0, 0);
    let file =
        std::fs::File::open(file_path).map_err(|e| format!("Error abriendo archivo: {}", e))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("Error leyendo ZIP: {}", e))?;

    // TIX nativo (con project.json): restauración completa preservando
    // videos/tracks/audio/timeseries/training_jobs.
    if detection.format == "tix" {
        let has_project_json = (0..archive.len())
            .filter_map(|i| archive.by_index(i).ok().map(|f| f.name().to_string()))
            .any(|n| n.eq_ignore_ascii_case("project.json"));
        if has_project_json {
            emit_phase("saving", 50.0, 0, 0);
            let result = tix::restore_full_project(
                state,
                &mut archive,
                project_name,
                |phase, pct, cur, tot| {
                    emit_phase(phase, pct, cur, tot);
                },
            )?;
            return Ok(result);
        }
    }

    // Importar datos según formato
    emit_phase("parsing", 25.0, 0, 0);
    let import_data = match detection.format.as_str() {
        "yolo-detection" | "yolo-segmentation" => {
            let is_seg = detection.format == "yolo-segmentation";
            yolo::import_data(&mut archive, &detection.project_type, is_seg)?
        }
        "coco" => coco::import_data(&mut archive, &detection.project_type)?,
        "pascal-voc" => pascal_voc::import_data(&mut archive)?,
        "csv-detection" | "csv-classification" | "csv-keypoints" | "csv-landmarks" => {
            let csv_type = detection.format.strip_prefix("csv-").unwrap_or("detection");
            csv_import::import_data(&mut archive, csv_type)?
        }
        "unet-masks" => unet_masks::import_data(&mut archive)?,
        "folders-by-class" => folders_by_class::import_data(&mut archive)?,
        "tix" => tix::import_data(&mut archive, &detection.project_type)?,
        _ => return Err(format!("Formato no soportado: {}", detection.format)),
    };

    if import_data.classes.is_empty() {
        return Err("No se encontraron clases en el dataset".to_string());
    }
    if import_data.images.is_empty() {
        return Err("No se encontraron imágenes en el dataset".to_string());
    }

    // Crear proyecto usando AppState
    emit_phase("saving", 50.0, 0, import_data.images.len());
    for aviso in &import_data.warnings {
        log::warn!("Importación ({}): {}", detection.format, aviso);
    }
    let project_type = import_data
        .project_type
        .as_deref()
        .unwrap_or(&detection.project_type);
    let project_id = state.create_project(project_name, project_type, &import_data.classes, None)?;

    // Guardar imágenes (throttle progreso ~10/seg)
    let total_imgs = import_data.images.len();
    let total = total_imgs as f64;
    let mut total_annotations = 0;
    let mut last_emit = std::time::Instant::now()
        .checked_sub(std::time::Duration::from_secs(1))
        .unwrap_or_else(std::time::Instant::now);

    for (i, img) in import_data.images.iter().enumerate() {
        total_annotations += img.annotations.len();

        // Guardar imagen usando upload_image_bytes de AppState
        state.upload_image_bytes(
            &project_id,
            &img.name,
            &img.data,
            &img.annotations,
            None, // video_id
            None, // frame_index
        )?;

        if last_emit.elapsed() >= std::time::Duration::from_millis(100) || i + 1 == total_imgs {
            let pct = 50.0 + ((i + 1) as f64 / total) * 45.0;
            emit_phase("saving", pct, i + 1, total_imgs);
            last_emit = std::time::Instant::now();
        }
    }

    emit_phase("done", 100.0, total_imgs, total_imgs);

    Ok(ImportResult {
        project_id,
        stats: ImportStats {
            images_count: import_data.images.len(),
            classes_count: import_data.classes.len(),
            annotations_count: total_annotations,
        },
        warnings: import_data.warnings,
    })
}
