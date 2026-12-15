use axum::{
    extract::{Path, Request, State},
    http::{header, StatusCode},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use tauri::{Emitter, Manager};

use super::web_ui;
use crate::serve::ServeState;
use crate::store::project_file::AnnotationEntry;
use crate::store::AppState;

// ─── Estado compartido ──────────────────────────────────────────────────────

#[derive(Clone)]
pub struct AppServeState {
    pub app_handle: tauri::AppHandle,
    pub project_ids: Vec<String>,
    pub token: String,
}

impl AppServeState {
    fn app_state(&self) -> tauri::State<'_, AppState> {
        self.app_handle.state::<AppState>()
    }

    /// Verifica que el project_id esté en la lista de compartidos
    fn check_project(&self, project_id: &str) -> Result<(), (StatusCode, String)> {
        if self.project_ids.contains(&project_id.to_string()) {
            Ok(())
        } else {
            Err((StatusCode::FORBIDDEN, "Proyecto no compartido".to_string()))
        }
    }
}

// ─── Router ─────────────────────────────────────────────────────────────────

pub fn build_router(
    project_ids: Vec<String>,
    app_handle: tauri::AppHandle,
    token: String,
) -> Router {
    let state = AppServeState {
        app_handle,
        project_ids,
        token,
    };

    let protected = Router::new()
        .route("/api/projects", get(list_projects))
        .route("/api/projects/{project_id}", get(get_project_info))
        .route("/api/projects/{project_id}/images", get(list_images))
        .route(
            "/api/projects/{project_id}/images/{image_id}",
            get(get_image),
        )
        .route(
            "/api/projects/{project_id}/images/{image_id}/file",
            get(get_image_file),
        )
        .route(
            "/api/projects/{project_id}/images/{image_id}/thumbnail",
            get(get_image_thumbnail),
        )
        .route(
            "/api/projects/{project_id}/images/{image_id}/annotations",
            get(get_annotations),
        )
        .route(
            "/api/projects/{project_id}/images/{image_id}/annotations",
            post(save_annotations),
        )
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth_middleware,
        ));

    Router::new()
        .route("/", get(serve_index))
        .route("/api/health", get(health_check))
        .merge(protected)
        .with_state(state)
}

// ─── Auth middleware ────────────────────────────────────────────────────────

async fn auth_middleware(
    State(state): State<AppServeState>,
    req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let provided = extract_token(&req);
    let provided = match provided {
        Some(t) => t,
        None => return Err(StatusCode::UNAUTHORIZED),
    };
    let expected = state.token.as_bytes();
    let got = provided.as_bytes();
    if expected.len() != got.len() || expected.ct_eq(got).unwrap_u8() != 1 {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(next.run(req).await)
}

fn extract_token(req: &Request) -> Option<String> {
    if let Some(h) = req.headers().get(header::AUTHORIZATION) {
        if let Ok(s) = h.to_str() {
            if let Some(rest) = s.strip_prefix("Bearer ") {
                return Some(rest.trim().to_string());
            }
        }
    }
    let q = req.uri().query()?;
    for pair in q.split('&') {
        let (k, v) = pair.split_once('=')?;

        if k == "token" {
            return Some(urlencoding_decode(v));
        }
    }
    None
}

fn urlencoding_decode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(((h * 16 + l) as u8) as char);
                i += 3;
                continue;
            }
        }
        if bytes[i] == b'+' {
            out.push(' ');
        } else {
            out.push(bytes[i] as char);
        }
        i += 1;
    }
    out
}

// ─── Handlers ───────────────────────────────────────────────────────────────

async fn serve_index() -> Html<&'static str> {
    Html(web_ui::INDEX_HTML)
}

async fn health_check() -> &'static str {
    "ok"
}

// ─── GET /api/projects ──────────────────────────────────────────────────────

#[derive(Serialize)]
struct ProjectListItem {
    id: String,
    name: String,
    #[serde(rename = "type")]
    project_type: String,
    #[serde(rename = "imageCount")]
    image_count: usize,
    #[serde(rename = "autoSave")]
    auto_save: bool,
}

async fn list_projects(
    State(state): State<AppServeState>,
) -> Result<Json<Vec<ProjectListItem>>, (StatusCode, String)> {
    let serve_state = state.app_handle.state::<ServeState>();
    let auto_save = serve_state.get_auto_save().await;
    let app = state.app_state();

    let mut items = Vec::new();
    for pid in &state.project_ids {
        if let Ok(item) = app.with_project(pid, |pf| ProjectListItem {
            id: pf.id.clone(),
            name: pf.name.clone(),
            project_type: pf.project_type.clone(),
            image_count: pf.images.len(),
            auto_save,
        }) {
            items.push(item);
        }
    }

    Ok(Json(items))
}

// ─── GET /api/projects/{project_id} ─────────────────────────────────────────

#[derive(Serialize)]
struct ProjectInfo {
    id: String,
    name: String,
    #[serde(rename = "type")]
    project_type: String,
    classes: Vec<ClassInfo>,
    #[serde(rename = "imageCount")]
    image_count: usize,
    #[serde(rename = "autoSave")]
    auto_save: bool,
}

#[derive(Serialize)]
struct ClassInfo {
    id: i64,
    name: String,
    color: String,
}

async fn get_project_info(
    State(state): State<AppServeState>,
    Path(project_id): Path<String>,
) -> Result<Json<ProjectInfo>, (StatusCode, String)> {
    state.check_project(&project_id)?;
    let serve_state = state.app_handle.state::<ServeState>();
    let auto_save = serve_state.get_auto_save().await;

    let info = state
        .app_state()
        .with_project(&project_id, |pf| ProjectInfo {
            id: pf.id.clone(),
            name: pf.name.clone(),
            project_type: pf.project_type.clone(),
            classes: pf
                .classes
                .iter()
                .map(|c| ClassInfo {
                    id: c.id,
                    name: c.name.clone(),
                    color: c.color.clone(),
                })
                .collect(),
            image_count: pf.images.len(),
            auto_save,
        })
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;

    Ok(Json(info))
}

// ─── GET /api/projects/{project_id}/images ──────────────────────────────────

#[derive(Serialize)]
struct ImageSummary {
    id: String,
    name: String,
    width: u32,
    height: u32,
    status: String,
    #[serde(rename = "annotationCount")]
    annotation_count: usize,
}

async fn list_images(
    State(state): State<AppServeState>,
    Path(project_id): Path<String>,
) -> Result<Json<Vec<ImageSummary>>, (StatusCode, String)> {
    state.check_project(&project_id)?;
    let images = state
        .app_state()
        .with_project(&project_id, |pf| {
            pf.images
                .iter()
                .map(|i| ImageSummary {
                    id: i.id.clone(),
                    name: i.name.clone(),
                    width: i.width,
                    height: i.height,
                    status: i.status.clone(),
                    annotation_count: i.annotations.len(),
                })
                .collect::<Vec<_>>()
        })
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;

    Ok(Json(images))
}

// ─── GET /api/projects/{project_id}/images/{image_id} ───────────────────────

async fn get_image(
    State(state): State<AppServeState>,
    Path((project_id, image_id)): Path<(String, String)>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    state.check_project(&project_id)?;
    let img = state
        .app_state()
        .store_get_image(&project_id, &image_id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?
        .ok_or_else(|| (StatusCode::NOT_FOUND, "Imagen no encontrada".to_string()))?;
    Ok(Json(img))
}

// ─── GET /api/projects/{project_id}/images/{image_id}/file ──────────────────

async fn get_image_file(
    State(state): State<AppServeState>,
    Path((project_id, image_id)): Path<(String, String)>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    state.check_project(&project_id)?;
    let path = state
        .app_state()
        .get_image_file_path(&project_id, &image_id)
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    // Descifrando si hace falta: el servidor web sirve las mismas imágenes que
    // la app, y en un proyecto cifrado los bytes del disco son ruido.
    let bytes = crate::store::io::leer_ruta(&path)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let mime = mime_from_path(&path);
    Ok((
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "private, no-store".to_string()),
        ],
        bytes,
    ))
}

/// Ruta de la miniatura de una imagen, solo si el id es un nombre simple.
pub(crate) fn ruta_miniatura(project_dir: &std::path::Path, image_id: &str) -> Option<std::path::PathBuf> {
    let simple = !image_id.is_empty()
        && image_id.len() <= 128
        && image_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    simple.then(|| project_dir.join("thumbnails").join(format!("{}.jpg", image_id)))
}

#[cfg(test)]
mod seguridad_tests {
    use super::ruta_miniatura;
    use std::path::Path;

    #[test]
    fn el_id_de_miniatura_no_puede_salir_de_thumbnails() {
        let d = Path::new("/p");
        assert!(ruta_miniatura(d, "../../etc/x").is_none());
        assert!(ruta_miniatura(d, "a/b").is_none());
        assert!(ruta_miniatura(d, "..").is_none());
        assert!(ruta_miniatura(d, "").is_none());
        assert!(ruta_miniatura(d, "a\\b").is_none());
        assert_eq!(
            ruta_miniatura(d, "1b4e28ba-2fa1-11d2").unwrap(),
            Path::new("/p/thumbnails/1b4e28ba-2fa1-11d2.jpg")
        );
    }

    fn anotacion(id: &str, x: f64) -> super::AnnotationEntry {
        serde_json::from_value(serde_json::json!({
            "id": id, "type": "bbox", "classId": 0,
            "data": { "x": x, "y": 0, "width": 1, "height": 1 },
        }))
        .unwrap()
    }

    #[test]
    fn el_cliente_remoto_no_fija_la_procedencia() {
        let mut ia = anotacion("a", 1.0);
        ia.source = "ai".into();
        ia.origin = Some("model".into());
        ia.model_id = Some("m1".into());
        ia.review = Some("unreviewed".into());

        // Llega la misma predicción "aceptada" por el cliente, movida, y un
        // trazo nuevo que dice venir de un modelo.
        let mut movida = anotacion("a", 5.0);
        movida.review = Some("accepted".into());
        let mut nueva = anotacion("b", 2.0);
        nueva.source = "ai".into();
        nueva.origin = Some("model".into());
        nueva.review = Some("accepted".into());

        let out = super::fijar_procedencia_remota(&[ia], vec![movida, nueva], 10.0);
        assert_eq!(out[0].origin.as_deref(), Some("model"));
        assert_eq!(out[0].model_id.as_deref(), Some("m1"));
        assert_eq!(out[0].review.as_deref(), Some("corrected"));
        assert_eq!(out[1].origin.as_deref(), Some("manual"));
        assert_eq!(out[1].source, "user");
        assert_eq!(out[1].review, None);
    }
}

// ─── GET /api/projects/{project_id}/images/{image_id}/thumbnail ─────────────

async fn get_image_thumbnail(
    State(state): State<AppServeState>,
    Path((project_id, image_id)): Path<(String, String)>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    state.check_project(&project_id)?;
    let project_dir = state
        .app_state()
        .project_dir(&project_id)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    // `image_id` viene de la URL y axum decodifica `%2F`: sin validarlo, un id
    // `../../x` sacaba la lectura de `thumbnails/` (cualquier `*.jpg` legible).
    let thumb_path = ruta_miniatura(&project_dir, &image_id)
        .ok_or((StatusCode::BAD_REQUEST, "Identificador de imagen inválido".to_string()))?;

    if thumb_path.exists() {
        let bytes = crate::store::io::leer_ruta(&thumb_path)
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
        return Ok((
            [
                (header::CONTENT_TYPE, "image/jpeg".to_string()),
                (header::CACHE_CONTROL, "private, no-store".to_string()),
            ],
            bytes,
        ));
    }

    // Fallback: imagen completa
    let path = state
        .app_state()
        .get_image_file_path(&project_id, &image_id)
        .map_err(|e| (StatusCode::NOT_FOUND, e))?;
    let bytes = crate::store::io::leer_ruta(&path)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok((
        [
            (header::CONTENT_TYPE, mime_from_path(&path)),
            (header::CACHE_CONTROL, "private, no-store".to_string()),
        ],
        bytes,
    ))
}

// ─── GET /api/projects/{project_id}/images/{image_id}/annotations ───────────

async fn get_annotations(
    State(state): State<AppServeState>,
    Path((project_id, image_id)): Path<(String, String)>,
) -> Result<Json<Vec<AnnotationEntry>>, (StatusCode, String)> {
    state.check_project(&project_id)?;
    let annotations = state
        .app_state()
        .with_project(&project_id, |pf| {
            pf.images
                .iter()
                .find(|i| i.id == image_id)
                .map(|i| i.annotations.clone())
                .unwrap_or_default()
        })
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(annotations))
}

// ─── POST /api/projects/{project_id}/images/{image_id}/annotations ──────────

#[derive(Deserialize)]
struct SaveAnnotationsRequest {
    annotations: Vec<AnnotationEntry>,
}

async fn save_annotations(
    State(state): State<AppServeState>,
    Path((project_id, image_id)): Path<(String, String)>,
    body: String,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    state.check_project(&project_id)?;
    let parsed: SaveAnnotationsRequest = serde_json::from_str(&body).map_err(|e| {
        log::error!(
            "Error deserializando annotations: {} — body: {}",
            e,
            &body[..body.len().min(500)]
        );
        (StatusCode::BAD_REQUEST, format!("JSON inválido: {}", e))
    })?;

    let count = parsed.annotations.len();
    log::info!(
        "Guardando {} anotaciones en proyecto {} imagen {}",
        count,
        project_id,
        image_id
    );

    // El cliente remoto manda anotaciones completas. La procedencia (de dónde
    // salió cada una y si se revisó) la decide el servidor: si no, un cliente
    // podía hacer pasar un trazo propio por una predicción aceptada y falsear
    // lo que reporta el contrato de modelo.
    let existentes = state
        .app_state()
        .with_project(&project_id, |pf| {
            pf.images
                .iter()
                .find(|i| i.id == image_id)
                .map(|i| i.annotations.clone())
        })
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?
        .ok_or((StatusCode::NOT_FOUND, "Imagen no encontrada".to_string()))?;
    let anotaciones = fijar_procedencia_remota(
        &existentes,
        parsed.annotations,
        crate::store::images::js_timestamp_pub(),
    );

    state
        .app_state()
        .save_annotations(&project_id, &image_id, &anotaciones)
        .map(|_| ())
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;

    match state.app_handle.emit(
        "db:images-changed",
        serde_json::json!({
            "projectId": &project_id,
            "action": "updated",
            "imageIds": [&image_id],
        }),
    ) {
        Ok(_) => log::info!("Evento db:images-changed emitido para {}", project_id),
        Err(e) => log::error!("Error emitiendo evento: {}", e),
    }

    Ok(Json(serde_json::json!({ "saved": count })))
}

// ─── Helpers ────────────────────────────────────────────────────────────────

/// Toma la procedencia de las anotaciones que ya existen y marca como manuales
/// las nuevas. Editar la geometría o la clase de una predicción la deja como
/// `corrected`, igual que en el canvas.
fn fijar_procedencia_remota(
    existentes: &[AnnotationEntry],
    entrantes: Vec<AnnotationEntry>,
    ahora: f64,
) -> Vec<AnnotationEntry> {
    entrantes
        .into_iter()
        .map(|mut a| {
            match existentes.iter().find(|e| e.id == a.id) {
                Some(e) => {
                    let cambiada = e.data != a.data || e.class_id != a.class_id;
                    a.source = e.source.clone();
                    a.confidence = e.confidence;
                    a.model_class_name = e.model_class_name.clone();
                    a.created_by = e.created_by.clone();
                    a.track_id = e.track_id.clone();
                    a.origin = e.origin.clone();
                    a.model_id = e.model_id.clone();
                    a.review = e.review.clone();
                    a.reviewed_by = e.reviewed_by.clone();
                    a.reviewed_at = e.reviewed_at;
                    a.created_at = e.created_at;
                    a.updated_at = e.updated_at;
                    if cambiada {
                        a.updated_at = Some(ahora);
                        if e.origen() == "model" {
                            a.review = Some("corrected".to_string());
                            a.reviewed_by = None;
                            a.reviewed_at = Some(ahora);
                        }
                    }
                }
                None => {
                    a.source = "user".to_string();
                    a.confidence = None;
                    a.model_class_name = None;
                    a.created_by = None;
                    a.track_id = None;
                    a.origin = Some("manual".to_string());
                    a.model_id = None;
                    a.review = None;
                    a.reviewed_by = None;
                    a.reviewed_at = None;
                    a.created_at = Some(ahora);
                    a.updated_at = None;
                }
            }
            a
        })
        .collect()
}

fn mime_from_path(path: &std::path::Path) -> String {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_lowercase())
        .as_deref()
    {
        Some("jpg") | Some("jpeg") => "image/jpeg".to_string(),
        Some("png") => "image/png".to_string(),
        Some("webp") => "image/webp".to_string(),
        Some("gif") => "image/gif".to_string(),
        Some("bmp") => "image/bmp".to_string(),
        Some("tiff") | Some("tif") => "image/tiff".to_string(),
        _ => "application/octet-stream".to_string(),
    }
}
