use std::path::{Path, PathBuf};

use crate::store::project_file::{
    AnnotationEntry, ImageEntry, PredictionEntry, ProjectFile, RejectedAnnotation,
};
use crate::store::safe_path::sanitize_filename;
use crate::store::state::AppState;

/// Calidad JPG usada para conversión retroactiva / normalización.
const JPG_QUALITY: u8 = 92;

/// Parámetros WebP derivados de un preset.
/// method: 0 (rápido) .. 6 (lento, mejor compresión).
struct WebpParams {
    lossless: bool,
    quality: f32,
    method: i32,
}

fn webp_params_for_preset(preset: &str) -> WebpParams {
    match preset {
        "lossless" => WebpParams {
            lossless: true,
            quality: 100.0,
            method: 4,
        },
        "max" => WebpParams {
            lossless: false,
            quality: 95.0,
            method: 4,
        },
        "high" => WebpParams {
            lossless: false,
            quality: 90.0,
            method: 4,
        },
        "balanced" => WebpParams {
            lossless: false,
            quality: 82.0,
            method: 2,
        },
        "fast" => WebpParams {
            lossless: false,
            quality: 75.0,
            method: 0,
        },
        _ => WebpParams {
            lossless: false,
            quality: 90.0,
            method: 4,
        },
    }
}

/// Encodea con preset por defecto ("high"). Mantiene compatibilidad.
pub fn encode_image(img: &image::DynamicImage, target_format: &str) -> Result<Vec<u8>, String> {
    encode_image_with_preset(img, target_format, "high")
}

/// Encodea una imagen al formato destino con preset de calidad.
/// `target_format` debe ser "jpg" o "webp". `preset` solo aplica a webp.
pub fn encode_image_with_preset(
    img: &image::DynamicImage,
    target_format: &str,
    preset: &str,
) -> Result<Vec<u8>, String> {
    match target_format {
        "webp" => {
            let p = webp_params_for_preset(preset);
            let encoder = webp::Encoder::from_image(img)
                .map_err(|e| format!("Error creando encoder WebP: {}", e))?;
            let data = if p.lossless {
                // encode_lossless ignora method/quality del config simple
                encoder.encode_lossless()
            } else if p.method == 4 {
                // Path simple: usa default method del libwebp wrapper
                encoder.encode(p.quality)
            } else {
                // Path avanzado: configurar method explícito
                let mut config = webp::WebPConfig::new()
                    .map_err(|_| "Error inicializando WebPConfig".to_string())?;
                config.lossless = 0;
                config.quality = p.quality;
                config.method = p.method;
                encoder
                    .encode_advanced(&config)
                    .map_err(|e| format!("Error WebP encode_advanced: {:?}", e))?
            };
            Ok(data.to_vec())
        }
        "jpg" | "jpeg" => {
            use image::codecs::jpeg::JpegEncoder;
            let rgb = img.to_rgb8();
            let mut out = Vec::new();
            let encoder = JpegEncoder::new_with_quality(&mut out, JPG_QUALITY);
            rgb.write_with_encoder(encoder)
                .map_err(|e| format!("Error codificando JPEG: {}", e))?;
            Ok(out)
        }
        other => Err(format!("Formato no soportado: {}", other)),
    }
}

/// Reemplaza la extensión de un nombre de archivo por la correspondiente al formato.
pub fn filename_with_format(file_name: &str, target_format: &str) -> String {
    let ext = if target_format == "webp" {
        "webp"
    } else {
        "jpg"
    };
    let stem = Path::new(file_name)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| file_name.to_string());
    format!("{}.{}", stem, ext)
}

/// Una imagen del lote de subida que no pudo entrar al proyecto.
#[derive(Debug, Clone, serde::Serialize)]
pub struct UploadFailure {
    pub file: String,
    pub error: String,
}

/// Resultado de una subida por lote: las que entraron y las que fallaron.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadReport {
    pub ids: Vec<String>,
    pub failed: Vec<UploadFailure>,
}

/// Reporte de conversión retroactiva
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ConversionReport {
    pub converted: usize,
    pub skipped: usize,
    pub failed: Vec<String>,
}

/// Timestamp JS
fn js_timestamp() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as f64
}

/// Timestamp JS (público, para uso desde commands)
pub fn js_timestamp_pub() -> f64 {
    js_timestamp()
}

/// Respuesta de imagen para el frontend (compatible con TauriAnnotixImage)
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ImageResponse {
    pub id: String,
    #[serde(rename = "projectId")]
    pub project_id: String,
    pub name: String,
    #[serde(rename = "blobPath")]
    pub blob_path: String,
    pub width: u32,
    pub height: u32,
    pub annotations: Vec<AnnotationEntry>,
    pub metadata: ImageMetadataResponse,
    #[serde(rename = "subjectId", skip_serializing_if = "Option::is_none")]
    pub subject_id: Option<String>,
    #[serde(rename = "videoId")]
    pub video_id: Option<String>,
    #[serde(rename = "frameIndex")]
    pub frame_index: Option<i64>,
    #[serde(rename = "isBackground")]
    pub is_background: bool,
    #[serde(rename = "lockedBy")]
    pub locked_by: Option<String>,
    #[serde(rename = "lockExpires")]
    pub lock_expires: Option<f64>,
    #[serde(rename = "downloadStatus", skip_serializing_if = "Option::is_none")]
    pub download_status: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub predictions: Vec<PredictionEntry>,
    /// De dónde salió, cuando salió de un archivo médico. Su presencia es lo que
    /// hace aparecer el control de ventana en el canvas: una foto normal no tiene
    /// rango que repartir.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub medical: Option<crate::store::project_file::MedicalInfo>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ImageMetadataResponse {
    pub uploaded: f64,
    pub annotated: Option<f64>,
    pub status: String,
}

fn entry_to_response(entry: &ImageEntry, project_id: &str) -> ImageResponse {
    ImageResponse {
        id: entry.id.clone(),
        project_id: project_id.to_string(),
        name: entry.name.clone(),
        blob_path: entry.file.clone(),
        width: entry.width,
        height: entry.height,
        annotations: entry.annotations.clone(),
        metadata: ImageMetadataResponse {
            uploaded: entry.uploaded,
            annotated: entry.annotated,
            status: entry.status.clone(),
        },
        subject_id: entry.subject_id.clone(),
        video_id: entry.video_id.clone(),
        frame_index: entry.frame_index,
        is_background: entry.is_background,
        locked_by: entry.locked_by.clone(),
        lock_expires: entry.lock_expires,
        download_status: entry.download_status.clone(),
        predictions: entry.predictions.clone(),
        medical: entry.medical.clone(),
    }
}

/// Conserva la procedencia al guardar las anotaciones de una imagen.
///
/// El guardado reemplaza la lista entera con lo que manda el cliente, y el
/// cliente no tiene por qué conocer los campos de procedencia: si los omite, el
/// reemplazo directo los borraría en silencio. Se fusiona contra lo que ya había,
/// emparejando por `id`.
///
/// Además es donde se detecta la **corrección**: si la geometría cambió respecto
/// de lo guardado y la etiqueta venía de un modelo, pasa a `corrected`. Aceptar
/// una sugerencia sin tocarla y corregirle la caja dicen cosas distintas del
/// modelo que la propuso, y sin compararlas aquí no hay otro momento en que se
/// sepa cuál de las dos ocurrió.
pub fn fusionar_procedencia(
    previas: &[AnnotationEntry],
    entrantes: &[AnnotationEntry],
    now: f64,
) -> Vec<AnnotationEntry> {
    entrantes
        .iter()
        .map(|entrante| {
            let mut ann = entrante.clone();
            match previas.iter().find(|p| p.id == ann.id) {
                Some(previa) => {
                    // Lo que el cliente no manda se conserva.
                    ann.origin = ann.origin.take().or_else(|| previa.origin.clone());
                    ann.model_id = ann.model_id.take().or_else(|| previa.model_id.clone());
                    ann.model_class_name = ann
                        .model_class_name
                        .take()
                        .or_else(|| previa.model_class_name.clone());
                    ann.confidence = ann.confidence.or(previa.confidence);
                    ann.created_by = ann.created_by.take().or_else(|| previa.created_by.clone());
                    ann.track_id = ann.track_id.take().or_else(|| previa.track_id.clone());
                    ann.created_at = ann.created_at.or(previa.created_at);
                    ann.reviewed_by = ann
                        .reviewed_by
                        .take()
                        .or_else(|| previa.reviewed_by.clone());
                    ann.reviewed_at = ann.reviewed_at.or(previa.reviewed_at);

                    let cambio = ann.data != previa.data || ann.class_id != previa.class_id;
                    if cambio {
                        ann.updated_at = Some(now);
                        // Sólo lo que no trazó una persona puede "corregirse":
                        // editar algo propio es seguir anotando, no revisar.
                        if matches!(previa.origen(), "model" | "track" | "import") {
                            ann.review = Some("corrected".to_string());
                            ann.reviewed_at = Some(now);
                        }
                    } else {
                        ann.review = ann.review.take().or_else(|| previa.review.clone());
                        ann.updated_at = ann.updated_at.or(previa.updated_at);
                    }
                }
                None => {
                    // Etiqueta nueva: si nadie declaró su origen, la trazó una
                    // persona en el canvas. Es el único caso donde `manual` no es
                    // una suposición.
                    if ann.origin.is_none() && ann.source == "user" {
                        ann.origin = Some("manual".to_string());
                    }
                    ann.created_at = ann.created_at.or(Some(now));
                }
            }
            ann
        })
        .collect()
}

/// Qué etiquetas desaparecieron en este guardado y hay que anotar como rechazadas.
///
/// Sólo lo que no trazó una persona: borrar algo propio es seguir anotando, y una
/// etiqueta de procedencia desconocida no permite afirmar que alguien rechazara la
/// sugerencia de un modelo —eso es lo que la v5 se negó a adivinar—.
///
/// El rechazo importa tanto como la aceptación: un modelo cuyas sugerencias se
/// borran nueve de cada diez veces no está pre-anotando, está dando trabajo, y
/// con la etiqueta borrada esa mitad del dato se perdía sin dejar rastro.
fn recoger_rechazadas(
    previas: &[AnnotationEntry],
    entrantes: &[AnnotationEntry],
    now: f64,
) -> Vec<RejectedAnnotation> {
    previas
        .iter()
        .filter(|p| !entrantes.iter().any(|e| e.id == p.id))
        .filter(|p| matches!(p.origen(), "model" | "track" | "import"))
        .map(|p| RejectedAnnotation {
            id: p.id.clone(),
            annotation_type: p.annotation_type.clone(),
            class_id: p.class_id,
            origin: p.origen().to_string(),
            model_id: p.model_id.clone(),
            confidence: p.confidence,
            rejected_at: now,
            rejected_by: p.created_by.clone(),
        })
        .collect()
}

/// Qué cambió en un guardado, para dejarlo en el registro de auditoría.
///
/// Se calcula comparando contra lo que había: el cliente manda la lista entera y
/// no dice qué tocó. Sin esto el registro diría «guardó» y no «borró la caja a7».
#[derive(Debug, Default)]
pub struct CambioAnotaciones {
    pub creadas: Vec<String>,
    pub editadas: Vec<String>,
    pub borradas: Vec<String>,
}

impl CambioAnotaciones {
    pub fn hubo_cambio(&self) -> bool {
        !self.creadas.is_empty() || !self.editadas.is_empty() || !self.borradas.is_empty()
    }
}

/// Compara lo guardado con lo que llega. Una edición es un cambio de geometría o
/// de clase: reordenar la lista o volver a guardar lo mismo no lo es, y un
/// registro que anotara eso sería ruido que esconde los cambios de verdad.
pub fn diff_anotaciones(
    previas: &[AnnotationEntry],
    entrantes: &[AnnotationEntry],
) -> CambioAnotaciones {
    let mut c = CambioAnotaciones::default();
    for e in entrantes {
        match previas.iter().find(|p| p.id == e.id) {
            None => c.creadas.push(e.id.clone()),
            Some(p) if p.data != e.data || p.class_id != e.class_id => {
                c.editadas.push(e.id.clone())
            }
            Some(_) => {}
        }
    }
    for p in previas {
        if !entrantes.iter().any(|e| e.id == p.id) {
            c.borradas.push(p.id.clone());
        }
    }
    c
}

/// Estado de las lecturas de una imagen.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadingsSummary {
    /// Cuántas lecturas pide la sesión. 1 = lectura única, el caso normal.
    pub replication: u32,
    pub blind: bool,
    /// Capas que hay, entregadas o no.
    pub total: usize,
    pub submitted: usize,
    /// Si la propia ya está entregada.
    pub mine_submitted: bool,
    /// Quiénes leyeron. En modo cegado sólo llega la propia, que es lo único que
    /// este par tiene en su `project.json`.
    pub authors: Vec<String>,
}

/// Quién es este par en la sesión y si la sesión lee cada muestra más de una vez.
///
/// Sale de `pf.p2p`, que ya guarda las reglas y ahora también el id de autor. El
/// guardado necesita las dos cosas para saber si lo que se está escribiendo es
/// «la» anotación de la imagen o **una lectura** firmada por alguien.
fn lectura_multiple_de(pf: &ProjectFile) -> Option<(String, String)> {
    let cfg = pf.p2p.as_ref()?;
    let reglas: crate::p2p::SessionRules = serde_json::from_value(cfg.rules.clone()).ok()?;
    if !reglas.lectura_multiple() {
        return None;
    }
    Some((cfg.author_id.clone()?, cfg.display_name.clone()))
}

/// Lo que queda tras guardar: las anotaciones fusionadas y el historial de
/// rechazos actualizado.
///
/// Va en una función aparte para poder probar la regla sin montar un proyecto en
/// disco: lo que importa verificar es qué cuenta como rechazo y cuándo deja de
/// contar, no el almacenamiento.
pub fn aplicar_guardado(
    previas: &[AnnotationEntry],
    rechazos_previos: &[RejectedAnnotation],
    entrantes: &[AnnotationEntry],
    now: f64,
) -> (Vec<AnnotationEntry>, Vec<RejectedAnnotation>) {
    let mut rechazos: Vec<RejectedAnnotation> = rechazos_previos
        .iter()
        // Una etiqueta que vuelve —deshacer, o una reconsolidación que la repone—
        // deja de estar rechazada: el historial describe lo que hay ahora, no todo
        // lo que alguna vez se borró.
        .filter(|r| !entrantes.iter().any(|a| a.id == r.id))
        .cloned()
        .collect();
    rechazos.extend(recoger_rechazadas(previas, entrantes, now));
    (fusionar_procedencia(previas, entrantes, now), rechazos)
}

/// Imagen a escribir en disco: bytes, dimensiones ya conocidas y, si viene de
/// un video, de qué fotograma sale.
pub struct NewImage<'a> {
    pub file_name: &'a str,
    pub data: &'a [u8],
    pub width: u32,
    pub height: u32,
    pub video_id: Option<&'a str>,
    pub frame_index: Option<i64>,
    /// Sujeto de la muestra. Los fotogramas lo heredan del video: si el video es
    /// de un paciente, sus fotogramas también, y sin eso el reparto agrupado no
    /// podría separarlos por sujeto.
    pub subject_id: Option<&'a str>,
}

impl AppState {
    /// Escribe imagen a disco y retorna (id, ImageEntry) SIN tocar project.json.
    /// Usa width/height conocidas para evitar decodificar el archivo.
    pub fn prepare_image_entry(
        &self,
        project_id: &str,
        image: NewImage<'_>,
    ) -> Result<(String, ImageEntry), String> {
        let NewImage {
            file_name,
            data,
            width,
            height,
            video_id,
            frame_index,
            subject_id,
        } = image;
        let images_dir = self.project_images_dir(project_id)?;
        std::fs::create_dir_all(&images_dir)
            .map_err(|e| format!("Error creando directorio de imágenes: {}", e))?;

        let id = uuid::Uuid::new_v4().to_string();
        let safe_file = sanitize_filename(file_name);
        let unique_name = format!("{}_{}", id, safe_file);
        let dest = images_dir.join(&unique_name);

        crate::store::io::escribir_ruta(&dest, data)?;

        let now = js_timestamp();

        let entry = ImageEntry {
            id: id.clone(),
            name: file_name.to_string(),
            file: unique_name,
            subject_id: subject_id.map(|s| s.to_string()),
            width,
            height,
            uploaded: now,
            annotated: None,
            status: "pending".to_string(),
            annotations: vec![],
            video_id: video_id.map(|s| s.to_string()),
            frame_index,
            is_background: false,
            locked_by: None,
            lock_expires: None,
            download_status: None,
            predictions: vec![],
            rejected: vec![],
            readings: vec![],
            medical: None,
        };

        Ok((id, entry))
    }

    /// Inserta un batch de ImageEntry en project.json con un solo flush a disco.
    pub fn commit_image_entries(
        &self,
        project_id: &str,
        entries: Vec<ImageEntry>,
    ) -> Result<(), String> {
        if entries.is_empty() {
            return Ok(());
        }
        let now = js_timestamp();
        // Fotogramas cuyo video ya no existe (se borró durante la extracción):
        // no se confirman y se retiran del disco, porque en project.json quedarían
        // fuera de la galería pero dentro de exportaciones y entrenamiento.
        let descartadas = self.with_project_mut_ret(project_id, |pf| {
            let (ok, huerfanas): (Vec<ImageEntry>, Vec<ImageEntry>) =
                entries.into_iter().partition(|e| match &e.video_id {
                    Some(v) => pf.videos.iter().any(|x| &x.id == v),
                    None => true,
                });
            if !ok.is_empty() {
                pf.images.extend(ok);
                pf.updated = now;
            }
            huerfanas
        })?;
        if !descartadas.is_empty() {
            let images_dir = self.project_images_dir(project_id)?;
            let thumbs_dir = self.project_thumbnails_dir(project_id)?;
            for e in &descartadas {
                let _ = std::fs::remove_file(images_dir.join(&e.file));
                let _ = std::fs::remove_file(thumbs_dir.join(format!("{}.jpg", e.id)));
            }
            return Err("El video ya no existe: fotogramas descartados".to_string());
        }
        Ok(())
    }

    /// Sube un lote y acepta las imágenes buenas aunque otras fallen: devuelve los
    /// ids de las que entraron y la lista de las que no (con su motivo). Los
    /// archivos que dejó a medias una imagen fallida se borran.
    pub fn upload_images_report<F: Fn(usize, usize, &str) + Send + Sync>(
        &self,
        project_id: &str,
        file_paths: &[String],
        on_progress: F,
    ) -> Result<UploadReport, String> {
        let (resultados, now) = self.procesar_lote(project_id, file_paths, on_progress)?;
        let mut entradas = Vec::with_capacity(resultados.len());
        let mut failed = Vec::new();
        for (ruta, r) in resultados {
            match r {
                Ok(e) => entradas.push(e),
                Err(error) => failed.push(UploadFailure { file: ruta, error }),
            }
        }
        let ids: Vec<String> = entradas.iter().map(|e| e.id.clone()).collect();
        if !entradas.is_empty() {
            self.with_project_mut(project_id, |pf| {
                pf.images.extend(entradas);
                pf.updated = now;
            })?;
        }
        Ok(UploadReport { ids, failed })
    }

    /// Variante estricta (MCP): o entra todo el lote o no entra nada. Si una
    /// imagen falla se borran también los archivos de las que sí se copiaron,
    /// para no dejar huérfanos, y se devuelve el primer error. Conserva la
    /// correspondencia ruta↔id que necesita quien la llama.
    pub fn upload_images_with_progress<F: Fn(usize, usize, &str) + Send + Sync>(
        &self,
        project_id: &str,
        file_paths: &[String],
        on_progress: F,
    ) -> Result<Vec<String>, String> {
        let (resultados, now) = self.procesar_lote(project_id, file_paths, on_progress)?;
        let images_dir = self.project_images_dir(project_id)?;
        let mut nuevas = Vec::with_capacity(resultados.len());
        let mut primer_error: Option<String> = None;
        for (_, r) in resultados {
            match r {
                Ok(e) => nuevas.push(e),
                Err(e) => {
                    primer_error.get_or_insert(e);
                }
            }
        }
        if let Some(e) = primer_error {
            for entrada in &nuevas {
                let _ = std::fs::remove_file(images_dir.join(&entrada.file));
            }
            return Err(e);
        }
        let ids: Vec<String> = nuevas.iter().map(|e| e.id.clone()).collect();
        self.with_project_mut(project_id, |pf| {
            pf.images.extend(nuevas);
            pf.updated = now;
        })?;
        Ok(ids)
    }

    /// Copia/convierte cada archivo del lote (en paralelo) sin tocar project.json.
    /// Devuelve, por ruta y en el mismo orden, la entrada o el error; cada imagen
    /// fallida limpia sus propios archivos parciales.
    #[allow(clippy::type_complexity)]
    fn procesar_lote<F: Fn(usize, usize, &str) + Send + Sync>(
        &self,
        project_id: &str,
        file_paths: &[String],
        on_progress: F,
    ) -> Result<(Vec<(String, Result<ImageEntry, String>)>, f64), String> {
        use rayon::prelude::*;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let images_dir = self.project_images_dir(project_id)?;
        std::fs::create_dir_all(&images_dir)
            .map_err(|e| format!("Error creando directorio de imágenes: {}", e))?;

        // Leer formato y preset del proyecto
        let (image_format, webp_preset) = self.with_project(project_id, |pf| {
            (pf.image_format.clone(), pf.webp_quality_preset.clone())
        })?;
        let target_format = image_format.as_str();

        let now = js_timestamp();
        let total = file_paths.len();
        let done = AtomicUsize::new(0);

        // Procesar imágenes en paralelo (decode + encode + write)
        let resultados: Vec<(String, Result<ImageEntry, String>)> = file_paths
            .par_iter()
            .map(|file_path| {
                let source = PathBuf::from(file_path);
                let file_name = source
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                let id = uuid::Uuid::new_v4().to_string();
                let safe_file = sanitize_filename(&file_name);
                let webp_name = format!("{}_{}", id, filename_with_format(&safe_file, "webp"));
                let plain_name = format!("{}_{}", id, safe_file);

                let r = (|| -> Result<ImageEntry, String> {
                    if file_name.is_empty() {
                        return Err("Nombre de archivo inválido".to_string());
                    }
                    let source_ext = Path::new(&file_name)
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("")
                        .to_lowercase();
                    let source_matches_target = source_ext == target_format
                        || (target_format == "jpg" && source_ext == "jpeg");

                    let (unique_name, width, height) = if target_format == "webp"
                        && !source_matches_target
                    {
                        let img = crate::store::io::abrir_imagen(&source).map_err(|e| {
                            format!("Error decodificando imagen {}: {}", file_name, e)
                        })?;
                        let w = img.width();
                        let h = img.height();
                        let dest = images_dir.join(&webp_name);
                        let data = encode_image_with_preset(&img, "webp", &webp_preset)?;
                        crate::store::io::escribir_ruta(&dest, &data)
                            .map_err(|e| format!("Error escribiendo WebP {}: {}", file_name, e))?;
                        (webp_name.clone(), w, h)
                    } else {
                        let dest = images_dir.join(&plain_name);
                        // Entra al proyecto: si está cifrado, entra cifrada.
                        let datos = std::fs::read(&source)
                            .map_err(|e| format!("Error leyendo imagen {}: {}", file_name, e))?;
                        crate::store::io::escribir_ruta(&dest, &datos)?;
                        let (w, h) = get_image_dimensions(&dest)
                            .map_err(|e| format!("Imagen {} no válida: {}", file_name, e))?;
                        (plain_name.clone(), w, h)
                    };

                    Ok(ImageEntry {
                        id: id.clone(),
                        name: file_name.clone(),
                        file: unique_name,
                        subject_id: None,
                        width,
                        height,
                        uploaded: now,
                        annotated: None,
                        status: "pending".to_string(),
                        annotations: vec![],
                        video_id: None,
                        frame_index: None,
                        is_background: false,
                        locked_by: None,
                        lock_expires: None,
                        download_status: None,
                        predictions: vec![],
                        rejected: vec![],
                        readings: vec![],
                        medical: None,
                    })
                })();

                if r.is_err() {
                    // Lo que alcanzó a escribirse de esta imagen no entra al
                    // proyecto: se borra para no dejar archivos huérfanos.
                    let _ = std::fs::remove_file(images_dir.join(&plain_name));
                    let _ = std::fs::remove_file(images_dir.join(&webp_name));
                }
                let i = done.fetch_add(1, Ordering::Relaxed);
                on_progress(i + 1, total, &file_name);
                (file_path.clone(), r)
            })
            .collect();

        on_progress(total, total, "");
        Ok((resultados, now))
    }

    pub fn upload_image_bytes(
        &self,
        project_id: &str,
        file_name: &str,
        data: &[u8],
        annotations: &[AnnotationEntry],
        video_id: Option<&str>,
        frame_index: Option<i64>,
    ) -> Result<String, String> {
        let images_dir = self.project_images_dir(project_id)?;
        std::fs::create_dir_all(&images_dir)
            .map_err(|e| format!("Error creando directorio de imágenes: {}", e))?;

        // Leer formato destino y preset del proyecto
        let (image_format, webp_preset) = self.with_project(project_id, |pf| {
            (pf.image_format.clone(), pf.webp_quality_preset.clone())
        })?;
        let target_format = image_format.as_str();

        let id = uuid::Uuid::new_v4().to_string();

        let source_ext = Path::new(file_name)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_lowercase();
        let source_matches_target =
            source_ext == target_format || (target_format == "jpg" && source_ext == "jpeg");

        let safe_file = sanitize_filename(file_name);
        let (unique_name, width, height) = if target_format == "webp" && !source_matches_target {
            let img = image::load_from_memory(data)
                .map_err(|e| format!("Error decodificando imagen: {}", e))?;
            let w = img.width();
            let h = img.height();
            let target_name = filename_with_format(&safe_file, "webp");
            let unique = format!("{}_{}", id, target_name);
            let dest = images_dir.join(&unique);
            let webp_data = encode_image_with_preset(&img, "webp", &webp_preset)?;
            crate::store::io::escribir_ruta(&dest, &webp_data)
                .map_err(|e| format!("Error escribiendo WebP: {}", e))?;
            (unique, w, h)
        } else {
            let unique = format!("{}_{}", id, safe_file);
            let dest = images_dir.join(&unique);
            crate::store::io::escribir_ruta(&dest, data)?;
            let (w, h) = get_image_dimensions(&dest)?;
            (unique, w, h)
        };
        let now = js_timestamp();
        let status = if annotations.is_empty() {
            "pending"
        } else {
            "annotated"
        };

        let entry = ImageEntry {
            id: id.clone(),
            name: file_name.to_string(),
            file: unique_name,
            subject_id: None,
            width,
            height,
            uploaded: now,
            annotated: if annotations.is_empty() {
                None
            } else {
                Some(now)
            },
            status: status.to_string(),
            annotations: annotations.to_vec(),
            video_id: video_id.map(|s| s.to_string()),
            frame_index,
            is_background: false,
            locked_by: None,
            lock_expires: None,
            download_status: None,
            predictions: vec![],
            rejected: vec![],
            readings: vec![],
            medical: None,
        };

        self.with_project_mut(project_id, |pf| {
            pf.images.push(entry);
            pf.updated = now;
        })?;

        Ok(id)
    }

    pub fn store_get_image(
        &self,
        project_id: &str,
        image_id: &str,
    ) -> Result<Option<ImageResponse>, String> {
        self.with_project(project_id, |pf| {
            pf.images
                .iter()
                .find(|i| i.id == image_id)
                .map(|i| entry_to_response(i, &pf.id))
        })
    }

    pub fn list_images(&self, project_id: &str) -> Result<Vec<ImageResponse>, String> {
        self.with_project(project_id, |pf| {
            pf.images
                .iter()
                .map(|i| entry_to_response(i, &pf.id))
                .collect()
        })
    }

    pub fn list_frames_by_video(
        &self,
        project_id: &str,
        video_id: &str,
    ) -> Result<Vec<ImageResponse>, String> {
        self.with_project(project_id, |pf| {
            let mut frames: Vec<ImageResponse> = pf
                .images
                .iter()
                .filter(|i| i.video_id.as_deref() == Some(video_id))
                .map(|i| entry_to_response(i, &pf.id))
                .collect();
            frames.sort_by_key(|f| f.frame_index.unwrap_or(0));
            frames
        })
    }

    /// Marca (o desmarca) una imagen como fondo: sin objetos a propósito.
    ///
    /// Solo tiene efecto mientras la imagen no tenga anotaciones; en cuanto
    /// tiene alguna es un positivo y la marca se ignora. Se guarda igualmente
    /// para no perderla si el usuario borra las cajas y vuelve atrás.
    pub fn set_image_background(
        &self,
        project_id: &str,
        image_id: &str,
        is_background: bool,
    ) -> Result<(), String> {
        let now = js_timestamp();
        let found = self.with_project_mut_ret(project_id, |pf| {
            let found = match pf.images.iter_mut().find(|i| i.id == image_id) {
                Some(img) => {
                    img.is_background = is_background;
                    // Un fondo confirmado no es una imagen pendiente de anotar.
                    if img.annotations.is_empty() {
                        img.status = if is_background {
                            "annotated".to_string()
                        } else {
                            "pending".to_string()
                        };
                        img.annotated = if is_background { Some(now) } else { None };
                    }
                    true
                }
                None => false,
            };
            pf.updated = now;
            found
        })?;

        if found {
            Ok(())
        } else {
            Err(format!("Imagen no encontrada: {}", image_id))
        }
    }

    /// Guarda y devuelve **lo que quedó escrito**, no lo que mandó el cliente.
    ///
    /// La diferencia importa fuera de aquí: en sesión P2P lo que se publica al doc
    /// tiene que ser esto. Publicando el payload del cliente —que no conoce los
    /// campos de procedencia— el par receptor recibía etiquetas sin origen ni
    /// modelo y las escribía encima de las suyas: la procedencia se perdía al
    /// sincronizar, en silencio.
    pub fn save_annotations(
        &self,
        project_id: &str,
        image_id: &str,
        annotations: &[AnnotationEntry],
    ) -> Result<Vec<AnnotationEntry>, String> {
        self.save_annotations_informe(project_id, image_id, annotations)
            .map(|(escritas, _)| escritas)
    }

    /// Como `save_annotations`, y además dice si el guardado cambió algo. El
    /// comando lo usa para no emitir `db:images-changed` en un guardado sin
    /// cambios (se dispara al cambiar de imagen): cada evento recarga la lista
    /// completa de imágenes en varios hooks a la vez.
    pub fn save_annotations_informe(
        &self,
        project_id: &str,
        image_id: &str,
        annotations: &[AnnotationEntry],
    ) -> Result<(Vec<AnnotationEntry>, bool), String> {
        let now = js_timestamp();
        let mut escritas = Vec::new();
        let mut cambio = CambioAnotaciones::default();
        let mut estado_cambio = false;
        self.with_project_mut(project_id, |pf| {
            // En una sesión de lectura múltiple, lo que uno anota es **su lectura**:
            // queda firmada aunque el par esté desconectado, y así el acuerdo se
            // puede calcular después sin depender de quién estaba en línea.
            let firma = lectura_multiple_de(pf);
            if let Some(img) = pf.images.iter_mut().find(|i| i.id == image_id) {
                cambio = diff_anotaciones(&img.annotations, annotations);
                let (fusionadas, rechazos) =
                    aplicar_guardado(&img.annotations, &img.rejected, annotations, now);
                escritas = fusionadas.clone();
                if let Some((autor, nombre)) = firma {
                    img.upsert_reading(&autor, Some(&nombre), fusionadas.clone(), now);
                }
                img.annotations = fusionadas;
                img.rejected = rechazos;
                let nuevo_estado = if annotations.is_empty() {
                    "pending".to_string()
                } else {
                    "annotated".to_string()
                };
                // Un cambio de estado también debe refrescar la galería.
                estado_cambio = img.status != nuevo_estado;
                img.status = nuevo_estado;
                img.annotated = if annotations.is_empty() {
                    None
                } else {
                    Some(now)
                };
            }
            pf.updated = now;
        })?;

        // Sólo cuando algo cambió de verdad: el guardado se dispara también al
        // cambiar de imagen, y registrar eso llenaría la auditoría de líneas que
        // no cuentan nada y esconden las que sí.
        if cambio.hubo_cambio() {
            self.audit(
                project_id,
                crate::audit::events::ANNOTATIONS_SAVED,
                serde_json::json!({
                    "image_id": image_id,
                    "created": cambio.creadas,
                    "edited": cambio.editadas,
                    "deleted": cambio.borradas,
                }),
            );
        }
        Ok((escritas, cambio.hubo_cambio() || estado_cambio))
    }

    /// Entrega la propia lectura de una imagen.
    ///
    /// Entregar es un acto del evaluador: hasta que no lo hace, su capa es un
    /// borrador. El acuerdo entre evaluadores (etapa 7) se calcula sólo sobre
    /// capas entregadas, porque comparar contra un trabajo a medias mide prisa,
    /// no desacuerdo.
    pub fn submit_reading(&self, project_id: &str, image_id: &str) -> Result<(), String> {
        let now = js_timestamp();
        let mut hecho = false;
        self.with_project_mut(project_id, |pf| {
            let Some(autor) = pf.p2p.as_ref().and_then(|c| c.author_id.clone()) else {
                return;
            };
            if let Some(img) = pf.images.iter_mut().find(|i| i.id == image_id) {
                if let Some(capa) = img.readings.iter_mut().find(|r| r.author_id == autor) {
                    capa.status = "submitted".to_string();
                    capa.submitted_at = Some(now);
                    hecho = true;
                }
            }
            pf.updated = now;
        })?;
        if hecho {
            Ok(())
        } else {
            Err("No hay una lectura propia que entregar en esta imagen".to_string())
        }
    }

    /// Cuántas lecturas hay de una imagen y en qué estado, para que la UI pueda
    /// decir «2 de 3, falta la tuya» sin recorrer el proyecto entero.
    pub fn readings_summary(
        &self,
        project_id: &str,
        image_id: &str,
    ) -> Result<ReadingsSummary, String> {
        self.with_project(project_id, |pf| {
            let yo = pf.p2p.as_ref().and_then(|c| c.author_id.clone());
            let reglas: Option<crate::p2p::SessionRules> = pf
                .p2p
                .as_ref()
                .and_then(|c| serde_json::from_value(c.rules.clone()).ok());
            let img = pf.images.iter().find(|i| i.id == image_id);

            ReadingsSummary {
                replication: reglas.as_ref().map(|r| r.replication).unwrap_or(1),
                blind: reglas.map(|r| r.blind).unwrap_or(false),
                total: img.map(|i| i.readings.len()).unwrap_or(0),
                submitted: img.map(|i| i.submitted_readings()).unwrap_or(0),
                mine_submitted: match (img, yo.as_deref()) {
                    (Some(i), Some(a)) => i
                        .reading_of(a)
                        .map(|r| r.status == "submitted")
                        .unwrap_or(false),
                    _ => false,
                },
                authors: img
                    .map(|i| {
                        i.readings
                            .iter()
                            .map(|r| r.author_name.clone().unwrap_or_else(|| r.author_id.clone()))
                            .collect()
                    })
                    .unwrap_or_default(),
            }
        })
    }

    pub fn delete_image(&self, project_id: &str, image_id: &str) -> Result<(), String> {
        // Obtener el archivo antes de eliminar
        let file = self.with_project(project_id, |pf| {
            pf.images
                .iter()
                .find(|i| i.id == image_id)
                .map(|i| i.file.clone())
        })?;

        // Eliminar de project.json
        self.with_project_mut(project_id, |pf| {
            pf.images.retain(|i| i.id != image_id);
            pf.updated = js_timestamp();
        })?;

        // Eliminar archivo físico
        if let Some(file) = file {
            let images_dir = self.project_images_dir(project_id)?;
            let path = images_dir.join(&file);
            let _ = std::fs::remove_file(&path);

            // Intentar eliminar thumbnail también
            let thumbs_dir = self.project_thumbnails_dir(project_id)?;
            let thumb_path = thumbs_dir.join(format!("{}.jpg", image_id));
            let _ = std::fs::remove_file(&thumb_path);
        }

        Ok(())
    }
}

fn get_image_dimensions(path: &PathBuf) -> Result<(u32, u32), String> {
    if let Ok(dims) = image::image_dimensions(path) {
        return Ok(dims);
    }
    let img = crate::store::io::abrir_imagen(path)?;
    Ok((img.width(), img.height()))
}

impl AppState {
    /// Convierte todas las imágenes del proyecto al formato destino.
    /// Operación atómica por imagen (si falla una, la anterior queda intacta).
    /// Regenera thumbnails. Actualiza pf.image_format.
    pub fn convert_project_images(
        &self,
        project_id: &str,
        target_format: &str,
    ) -> Result<ConversionReport, String> {
        if target_format != "jpg" && target_format != "webp" {
            return Err(format!("Formato no soportado: {}", target_format));
        }
        let target_ext_lower = if target_format == "webp" {
            "webp"
        } else {
            "jpg"
        };

        use rayon::prelude::*;

        let images_dir = self.project_images_dir(project_id)?;
        let thumbs_dir = self.project_thumbnails_dir(project_id)?;
        std::fs::create_dir_all(&thumbs_dir)
            .map_err(|e| format!("Error creando thumbnails dir: {}", e))?;

        // Snapshot de imágenes y preset para iterar sin tener el lock
        let (entries, webp_preset): (Vec<(String, String)>, String) =
            self.with_project(project_id, |pf| {
                let e = pf
                    .images
                    .iter()
                    .map(|i| (i.id.clone(), i.file.clone()))
                    .collect();
                (e, pf.webp_quality_preset.clone())
            })?;

        enum ConvertOutcome {
            // (image_id, new_file_name, ruta del original a borrar al final)
            Converted(String, String, std::path::PathBuf),
            Skipped,
            Failed(String),
        }

        // Procesar en paralelo
        let outcomes: Vec<ConvertOutcome> = entries
            .par_iter()
            .map(|(image_id, file_name)| {
                let current_path = images_dir.join(file_name);
                let current_ext = Path::new(file_name)
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_lowercase();

                if current_ext == target_ext_lower {
                    return ConvertOutcome::Skipped;
                }

                let img = match crate::store::io::abrir_imagen(&current_path) {
                    Ok(i) => i,
                    Err(e) => {
                        return ConvertOutcome::Failed(format!(
                            "{}: decode fail ({})",
                            file_name, e
                        ))
                    }
                };

                let new_file_name = filename_with_format(file_name, target_format);
                let new_path = images_dir.join(&new_file_name);

                if new_path == current_path {
                    return ConvertOutcome::Skipped;
                }

                let encoded = match encode_image_with_preset(&img, target_format, &webp_preset) {
                    Ok(b) => b,
                    Err(e) => {
                        return ConvertOutcome::Failed(format!(
                            "{}: encode fail ({})",
                            file_name, e
                        ))
                    }
                };

                if let Err(e) = crate::store::io::escribir_ruta(&new_path, &encoded) {
                    return ConvertOutcome::Failed(format!("{}: write fail ({})", file_name, e));
                }

                // El original NO se borra aquí: hasta que `project.json` apunte
                // al archivo nuevo, es el único que la entrada conoce.

                let thumb = img.thumbnail(256, 256);
                let thumb_path = thumbs_dir.join(format!("{}.jpg", image_id));
                let _ = crate::store::io::guardar_imagen(
                    &thumb_path,
                    &thumb,
                    image::ImageFormat::Jpeg,
                );

                ConvertOutcome::Converted(image_id.clone(), new_file_name, current_path)
            })
            .collect();

        let mut converted = 0usize;
        let mut skipped = 0usize;
        let mut failed: Vec<String> = Vec::new();
        let mut new_files: Vec<(String, String)> = Vec::new();
        let mut originales: Vec<std::path::PathBuf> = Vec::new();
        for o in outcomes {
            match o {
                ConvertOutcome::Converted(id, name, original) => {
                    converted += 1;
                    new_files.push((id, name));
                    originales.push(original);
                }
                ConvertOutcome::Skipped => skipped += 1,
                ConvertOutcome::Failed(msg) => failed.push(msg),
            }
        }

        // Actualizar project.json con nuevos nombres y nuevo formato
        self.with_project_mut(project_id, |pf| {
            for (image_id, new_name) in new_files.iter() {
                if let Some(img) = pf.images.iter_mut().find(|i| &i.id == image_id) {
                    img.file = new_name.clone();
                }
            }
            pf.image_format = target_format.to_string();
            pf.updated = js_timestamp();
        })?;

        // Solo ahora, con `project.json` ya apuntando a los archivos nuevos, se
        // borran los originales. Antes se borraban uno a uno durante la
        // conversión: un cierre o un fallo a mitad dejaba entradas apuntando a
        // archivos que ya no existían.
        for original in originales {
            let _ = std::fs::remove_file(original);
        }

        Ok(ConversionReport {
            converted,
            skipped,
            failed,
        })
    }
}

#[cfg(test)]
mod tests_subida {
    use crate::store::state::AppState;
    use tempfile::TempDir;

    fn entorno() -> (TempDir, AppState, String) {
        let tmp = TempDir::new().unwrap();
        let proyectos = tmp.path().join("proyectos");
        std::fs::create_dir_all(&proyectos).unwrap();
        let state = AppState::with_data_dir(tmp.path().join("data")).unwrap();
        state.config.lock().unwrap().projects_dir = Some(proyectos);
        let pid = state.create_project("p", "detection", &[], None).unwrap();
        (tmp, state, pid)
    }

    fn lote(dir: &std::path::Path) -> Vec<String> {
        let ok = dir.join("buena.png");
        image::RgbImage::from_pixel(8, 8, image::Rgb([1, 2, 3])).save(&ok).unwrap();
        let mala = dir.join("rota.png");
        std::fs::write(&mala, b"esto no es un png").unwrap();
        vec![mala.to_string_lossy().into(), ok.to_string_lossy().into()]
    }

    /// Una imagen corrupta no descarta el lote, se informa y no deja archivos.
    #[test]
    fn un_fallo_no_descarta_el_lote_ni_deja_huerfanos() {
        let (tmp, state, pid) = entorno();
        let rutas = lote(tmp.path());
        let r = state.upload_images_report(&pid, &rutas, |_, _, _| {}).unwrap();
        assert_eq!(r.ids.len(), 1);
        assert_eq!(r.failed.len(), 1);
        assert!(r.failed[0].file.ends_with("rota.png"));
        let en_disco = std::fs::read_dir(state.project_images_dir(&pid).unwrap()).unwrap().count();
        assert_eq!(en_disco, 1, "quedó un archivo huérfano");
        let en_proyecto = state.with_project(&pid, |pf| pf.images.len()).unwrap();
        assert_eq!(en_proyecto, 1);
    }

    /// La variante estricta (MCP) falla entera pero tampoco deja archivos.
    #[test]
    fn la_variante_estricta_limpia_los_archivos_de_las_buenas() {
        let (tmp, state, pid) = entorno();
        let rutas = lote(tmp.path());
        assert!(state.upload_images_with_progress(&pid, &rutas, |_, _, _| {}).is_err());
        let en_disco = std::fs::read_dir(state.project_images_dir(&pid).unwrap()).unwrap().count();
        assert_eq!(en_disco, 0);
        assert_eq!(state.with_project(&pid, |pf| pf.images.len()).unwrap(), 0);
    }

    /// Guardar dos veces lo mismo no es un cambio: no debe emitirse el evento.
    #[test]
    fn un_guardado_sin_cambios_se_informa_como_tal() {
        let (tmp, state, pid) = entorno();
        let ok = tmp.path().join("a.png");
        image::RgbImage::from_pixel(8, 8, image::Rgb([1, 2, 3])).save(&ok).unwrap();
        let r = state
            .upload_images_report(&pid, &[ok.to_string_lossy().into()], |_, _, _| {})
            .unwrap();
        let ann: crate::store::project_file::AnnotationEntry = serde_json::from_value(
            serde_json::json!({"id":"x","type":"bbox","classId":0,
                "data":{"x":1.0,"y":1.0,"width":3.0,"height":3.0}}),
        )
        .unwrap();
        let (_, cambio1) = state.save_annotations_informe(&pid, &r.ids[0], &[ann.clone()]).unwrap();
        assert!(cambio1);
        let (_, cambio2) = state.save_annotations_informe(&pid, &r.ids[0], &[ann]).unwrap();
        assert!(!cambio2, "un guardado idéntico se reportó como cambio");
    }
}
