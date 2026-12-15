use tauri::{AppHandle, Emitter, Manager, State};

use crate::p2p::node::P2pState;
use crate::p2p::P2pPermission;
use crate::store::images::{ConversionReport, ImageResponse, UploadReport};
use crate::store::project_file::AnnotationEntry;
use crate::store::AppState;

#[tauri::command]
pub async fn upload_images(
    state: State<'_, AppState>,
    p2p: State<'_, P2pState>,
    app: AppHandle,
    project_id: String,
    file_paths: Vec<String>,
) -> Result<UploadReport, String> {
    p2p.check_permission(&project_id, P2pPermission::UploadData)
        .await?;
    let _ = state;
    let app_cb = app.clone();
    let pid = project_id.clone();
    let project_id_clone = project_id.clone();
    let file_paths_clone = file_paths.clone();
    let app_for_state = app.clone();
    let report = tauri::async_runtime::spawn_blocking(move || -> Result<UploadReport, String> {
        let state = app_for_state.state::<AppState>();
        // Throttle ~10 eventos/seg para uploads masivos. Siempre emite primer
        // y último ítem para que el usuario vea inicio y fin.
        let last_emit = std::sync::Mutex::new(
            std::time::Instant::now()
                .checked_sub(std::time::Duration::from_secs(1))
                .unwrap_or_else(std::time::Instant::now),
        );
        state.upload_images_report(
            &project_id_clone,
            &file_paths_clone,
            move |current, total, name| {
                let mut le = last_emit.lock().unwrap();
                let is_edge = current == 1 || current == total;
                if is_edge || le.elapsed() >= std::time::Duration::from_millis(100) {
                    let _ = app_cb.emit(
                        "upload:progress",
                        serde_json::json!({
                            "projectId": pid,
                            "current": current,
                            "total": total,
                            "fileName": name,
                        }),
                    );
                    *le = std::time::Instant::now();
                }
            },
        )
    })
    .await
    .map_err(|e| format!("Join error: {}", e))??;
    let ids = report.ids.clone();
    if !ids.is_empty() {
        let _ = app.emit(
            "db:images-changed",
            serde_json::json!({
                "projectId": &project_id,
                "action": "added",
                "imageIds": &ids,
            }),
        );
    }

    // Sincronizar imágenes nuevas al doc P2P si hay sesión activa
    let has_session = p2p.get_session_info(&project_id).await.is_some();
    if has_session {
        for image_id in &ids {
            let img_info = state.with_project(&project_id, |pf| {
                pf.images.iter().find(|i| &i.id == image_id).cloned()
            })?;
            if let Some(image) = img_info {
                let images_dir = state.project_images_dir(&project_id)?;
                let image_path = images_dir.join(&image.file);
                if let Err(e) =
                    crate::p2p::sync::sync_new_image_to_doc(&p2p, &project_id, &image, &image_path)
                        .await
                {
                    log::warn!("Error sincronizando imagen {} al P2P: {}", image_id, e);
                }
            }
        }
    }

    Ok(report)
}

#[tauri::command]
pub async fn upload_image_bytes(
    state: State<'_, AppState>,
    p2p: State<'_, P2pState>,
    app: AppHandle,
    project_id: String,
    file_name: String,
    data: Vec<u8>,
    annotations: Vec<AnnotationEntry>,
) -> Result<String, String> {
    p2p.check_permission(&project_id, P2pPermission::UploadData)
        .await?;
    let _ = state;
    let app_for_state = app.clone();
    let pid = project_id.clone();
    let fname = file_name.clone();
    let annots = annotations.clone();
    let id = tauri::async_runtime::spawn_blocking(move || -> Result<String, String> {
        let state = app_for_state.state::<AppState>();
        state.upload_image_bytes(&pid, &fname, &data, &annots, None, None)
    })
    .await
    .map_err(|e| format!("Join error: {}", e))??;
    let _ = app.emit(
        "db:images-changed",
        serde_json::json!({
            "projectId": &project_id,
            "action": "added",
            "imageIds": [&id],
        }),
    );

    // Sincronizar imagen al doc P2P si hay sesión activa
    let has_session = p2p.get_session_info(&project_id).await.is_some();
    if has_session {
        let img_info = state.with_project(&project_id, |pf| {
            pf.images.iter().find(|i| i.id == id).cloned()
        })?;
        if let Some(image) = img_info {
            let images_dir = state.project_images_dir(&project_id)?;
            let image_path = images_dir.join(&image.file);
            if let Err(e) =
                crate::p2p::sync::sync_new_image_to_doc(&p2p, &project_id, &image, &image_path)
                    .await
            {
                log::warn!("Error sincronizando imagen {} al P2P: {}", id, e);
            }
        }
    }

    Ok(id)
}

#[tauri::command]
pub fn get_image(
    state: State<'_, AppState>,
    project_id: String,
    id: String,
) -> Result<Option<ImageResponse>, String> {
    state.store_get_image(&project_id, &id)
}

#[tauri::command]
pub fn list_images_by_project(
    state: State<'_, AppState>,
    project_id: String,
) -> Result<Vec<ImageResponse>, String> {
    state.list_images(&project_id)
}

/// Los bytes de una imagen, ya descifrados.
///
/// Es el camino por el que la interfaz carga las imágenes de un proyecto
/// cifrado: el webview lee del disco por su cuenta con `convertFileSrc`, y de un
/// archivo cifrado sólo sacaría ruido.
#[tauri::command]
pub fn get_image_data(
    state: State<'_, AppState>,
    project_id: String,
    id: String,
) -> Result<Vec<u8>, String> {
    let path = state.get_image_file_path(&project_id, &id)?;
    crate::store::io::leer_ruta(&path)
}

/// Los bytes del thumbnail, ya descifrados. Devuelve `None` si no se ha
/// generado todavía, que no es un error: la galería lo pide y lo encarga.
#[tauri::command]
pub fn get_thumbnail_data(
    state: State<'_, AppState>,
    project_id: String,
    id: String,
) -> Result<Option<Vec<u8>>, String> {
    let ruta = state
        .project_thumbnails_dir(&project_id)?
        .join(format!("{id}.jpg"));
    if !ruta.exists() {
        return Ok(None);
    }
    crate::store::io::leer_ruta(&ruta).map(Some)
}

#[tauri::command]
pub fn get_image_file_path(
    state: State<'_, AppState>,
    project_id: String,
    id: String,
) -> Result<String, String> {
    let path = state.get_image_file_path(&project_id, &id)?;
    Ok(path.to_string_lossy().to_string())
}

/// Marca o desmarca una imagen como fondo (imagen sin objetos, a propósito).
///
/// Una imagen sin anotaciones se descarta del entrenamiento porque no se puede
/// distinguir de una que nadie anotó todavía. Esta marca es esa distinción: la
/// convierte en un negativo real, que en detección es un ejemplo tan válido
/// como cualquier caja.
#[tauri::command]
pub async fn set_image_background(
    state: State<'_, AppState>,
    p2p: State<'_, P2pState>,
    app: AppHandle,
    project_id: String,
    image_id: String,
    is_background: bool,
) -> Result<(), String> {
    p2p.check_permission(&project_id, P2pPermission::Annotate)
        .await?;

    state.set_image_background(&project_id, &image_id, is_background)?;
    let _ = app.emit(
        "db:images-changed",
        serde_json::json!({
            "projectId": &project_id,
            "action": "updated",
            "imageIds": [&image_id],
        }),
    );

    Ok(())
}

#[tauri::command]
pub async fn save_annotations(
    state: State<'_, AppState>,
    p2p: State<'_, P2pState>,
    app: AppHandle,
    project_id: String,
    image_id: String,
    mut annotations: Vec<AnnotationEntry>,
) -> Result<(), String> {
    p2p.check_permission(&project_id, P2pPermission::Annotate)
        .await?;

    // En sesión P2P, sellar autor en las marcas nuevas (las que aún no tienen).
    // Permite mostrar quién creó cada anotación; se conserva al sincronizar/editar.
    if let Some(info) = p2p.get_session_info(&project_id).await {
        if !info.my_display_name.is_empty() {
            for ann in annotations.iter_mut() {
                if ann.created_by.is_none() {
                    ann.created_by = Some(info.my_display_name.clone());
                }
            }
        }
    }

    // Lo que se publica al P2P es lo que quedó escrito, con la procedencia que el
    // guardado acaba de fusionar. El payload del cliente no la trae, y el par que
    // lo recibe escribe lo que le llega: publicarlo borraba origen, modelo y
    // revisión en el otro lado sin que nada avisara.
    let (escritas, hubo_cambio) =
        state.save_annotations_informe(&project_id, &image_id, &annotations)?;
    // Sin cambios no hay nada que refrescar: el guardado también se dispara al
    // cambiar de imagen y cada evento recarga toda la lista en varios hooks.
    if hubo_cambio {
        let _ = app.emit(
            "db:images-changed",
            serde_json::json!({
                "projectId": &project_id,
                "action": "updated",
                "imageIds": [&image_id],
            }),
        );
    }

    // Sincronizar anotaciones al doc P2P si hay sesión activa
    let has_session = p2p.get_session_info(&project_id).await.is_some();
    if has_session {
        if let Err(e) =
            crate::p2p::sync::sync_annotations_to_doc(&p2p, &project_id, &image_id, &escritas).await
        {
            log::warn!("Error sincronizando anotaciones al P2P: {}", e);
        }
    }

    Ok(())
}

/// Entrega la propia lectura de una imagen (sesiones de lectura múltiple).
#[tauri::command]
pub fn submit_reading(
    state: State<'_, AppState>,
    project_id: String,
    image_id: String,
) -> Result<(), String> {
    state.submit_reading(&project_id, &image_id)
}

/// Cuántas lecturas hay de una imagen y en qué estado.
#[tauri::command]
pub fn get_readings_summary(
    state: State<'_, AppState>,
    project_id: String,
    image_id: String,
) -> Result<crate::store::images::ReadingsSummary, String> {
    state.readings_summary(&project_id, &image_id)
}

#[tauri::command]
pub fn convert_project_images(
    state: State<'_, AppState>,
    app: AppHandle,
    project_id: String,
    target_format: String,
) -> Result<ConversionReport, String> {
    let report = state.convert_project_images(&project_id, &target_format)?;
    let _ = app.emit("db:projects-changed", ());
    let _ = app.emit(
        "db:images-changed",
        serde_json::json!({
            "projectId": &project_id,
            "action": "updated",
        }),
    );
    Ok(report)
}

#[tauri::command]
pub async fn delete_image(
    state: State<'_, AppState>,
    p2p: State<'_, P2pState>,
    app: AppHandle,
    project_id: String,
    id: String,
) -> Result<(), String> {
    p2p.check_permission(&project_id, P2pPermission::Delete)
        .await?;
    state.delete_image(&project_id, &id)?;
    let _ = app.emit(
        "db:images-changed",
        serde_json::json!({
            "projectId": &project_id,
            "action": "deleted",
            "imageIds": [&id],
        }),
    );
    Ok(())
}
