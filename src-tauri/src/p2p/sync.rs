use std::collections::HashMap;
use std::sync::Arc;

use bytes::Bytes;
use tauri::{Emitter, Manager};
use tokio::pin;

use crate::store::project_file::{
    AnnotationEntry, ClassDef, ImageEntry, ProjectFile, TimeSeriesEntry, TrackEntry,
    TsAnnotationEntry, VideoEntry,
};
use crate::store::safe_path::sanitize_filename;

use super::node::{IrohNode, P2pState};
use super::{ImageLockInfo, SessionRules};

/// Lee el contenido de un entry del doc via el blob store
async fn read_entry_bytes(
    entry: &iroh_docs::Entry,
    blobs: &iroh_blobs::api::Store,
) -> Result<Bytes, String> {
    let hash = entry.content_hash();
    blobs
        .blobs()
        .get_bytes(hash)
        .await
        .map_err(|e| format!("Error leyendo blob: {}", e))
}

/// Versión del protocolo P2P que habla esta app.
///
/// - 1: una anotación por imagen; la última escritura del stream ganaba.
/// - 2: una capa por evaluador (`readings`), locks por (imagen, evaluador) y
///   reparto replicado. Ver `docs/subsistema-p2p.md`.
///
/// Un par que hable una versión **menor** que la de la sesión no entiende lo que
/// hay en el documento: colapsaría las capas al reconstruir el proyecto y no
/// respetaría el cegado, porque ni siquiera sabe que existe. Por eso la sesión
/// declara su versión y quien se une la comprueba. No se puede hacer al revés —el
/// host no puede impedir que una app vieja abra el documento—, así que una sesión
/// de lectura múltiple **exige que todos actualicen**, y así está dicho en la UI.
pub const PROTOCOL_VERSION: u32 = 2;

/// Qué versión de protocolo necesita una sesión con estas reglas.
///
/// Una sesión normal sigue siendo compatible con las apps anteriores: lo que
/// rompe la compatibilidad es la lectura múltiple, no el hecho de actualizar.
pub fn protocolo_requerido(rules: &SessionRules) -> u32 {
    if rules.lectura_multiple() || rules.blind {
        2
    } else {
        1
    }
}

/// Lee la versión de protocolo que declara el documento. Sin la clave es una
/// sesión anterior a que esto existiera, que por definición es la 1.
pub async fn read_protocol_version(
    node: &Arc<IrohNode>,
    namespace_id: iroh_docs::NamespaceId,
) -> u32 {
    let Ok(Some(doc)) = node.docs.open(namespace_id).await else {
        return 1;
    };
    let Ok(Some(entry)) = doc
        .get_one(iroh_docs::store::Query::key_exact(b"meta/protocol_version"))
        .await
    else {
        return 1;
    };
    match read_entry_bytes(&entry, &node.blobs_store).await {
        Ok(bytes) => String::from_utf8_lossy(&bytes).trim().parse().unwrap_or(1),
        Err(_) => 1,
    }
}

/// Escribe metadatos del host al iroh-doc: hash del secreto, node_id del host, y reglas
pub async fn write_host_meta(
    p2p: &P2pState,
    project_id: &str,
    host_secret_hash: &str,
    host_node_id: &str,
    rules: &SessionRules,
) -> Result<(), String> {
    let node_guard = p2p.node.read().await;
    let node = node_guard.as_ref().ok_or("No hay nodo P2P activo")?;
    let sessions = p2p.sessions.read().await;
    let session = sessions
        .get(project_id)
        .ok_or("No hay sesión P2P activa para este proyecto")?;

    let doc = node
        .docs
        .open(session.namespace_id)
        .await
        .map_err(|e| format!("Error abriendo doc: {}", e))?
        .ok_or("Documento no encontrado")?;

    let author = session.author_id;

    // meta/host_secret_hash
    doc.set_bytes(
        author,
        b"meta/host_secret_hash".to_vec(),
        host_secret_hash.as_bytes().to_vec(),
    )
    .await
    .map_err(|e| format!("Error escribiendo host_secret_hash: {}", e))?;

    // meta/host_node_id
    doc.set_bytes(
        author,
        b"meta/host_node_id".to_vec(),
        host_node_id.as_bytes().to_vec(),
    )
    .await
    .map_err(|e| format!("Error escribiendo host_node_id: {}", e))?;

    // meta/protocol_version — lo que un par necesita hablar para entender este doc
    doc.set_bytes(
        author,
        b"meta/protocol_version".to_vec(),
        protocolo_requerido(rules).to_string().into_bytes(),
    )
    .await
    .map_err(|e| format!("Error escribiendo protocol_version: {}", e))?;

    // meta/rules
    let rules_json =
        serde_json::to_vec(rules).map_err(|e| format!("Error serializando rules: {}", e))?;
    doc.set_bytes(author, b"meta/rules".to_vec(), rules_json)
        .await
        .map_err(|e| format!("Error escribiendo rules: {}", e))?;

    Ok(())
}

/// Verifica si un secreto de host coincide con el hash almacenado en el doc
pub async fn verify_host_secret(
    _p2p: &P2pState,
    secret: &str,
    node: &Arc<IrohNode>,
    namespace_id: iroh_docs::NamespaceId,
) -> bool {
    let doc = match node.docs.open(namespace_id).await {
        Ok(Some(doc)) => doc,
        _ => return false,
    };

    let blobs: &iroh_blobs::api::Store = &node.blobs_store;

    let entry = match doc
        .get_one(iroh_docs::store::Query::key_exact(b"meta/host_secret_hash"))
        .await
    {
        Ok(Some(entry)) => entry,
        _ => return false,
    };

    let stored_hash = match read_entry_bytes(&entry, blobs).await {
        Ok(bytes) => String::from_utf8_lossy(&bytes).to_string(),
        Err(_) => return false,
    };

    let provided_hash = P2pState::hash_secret(secret);
    stored_hash == provided_hash
}

/// Lee las reglas de sesión desde el iroh-doc
pub async fn read_rules_from_doc(
    node: &Arc<IrohNode>,
    namespace_id: iroh_docs::NamespaceId,
) -> Result<SessionRules, String> {
    let doc = node
        .docs
        .open(namespace_id)
        .await
        .map_err(|e| format!("Error abriendo doc: {}", e))?
        .ok_or("Documento no encontrado")?;

    let blobs: &iroh_blobs::api::Store = &node.blobs_store;

    let entry = doc
        .get_one(iroh_docs::store::Query::key_exact(b"meta/rules"))
        .await
        .map_err(|e| format!("Error leyendo rules: {}", e))?
        .ok_or("meta/rules no encontrado")?;

    let content = read_entry_bytes(&entry, blobs).await?;
    serde_json::from_slice(&content).map_err(|e| format!("Error deserializando rules: {}", e))
}

/// Nombre de cada autor del documento, sacado de las entradas de presencia.
///
/// Sirve sólo para que el informe de lecturas sea legible: un id de autor no le
/// dice nada a nadie. Si falta, la capa se queda sin nombre y no pasa nada.
async fn leer_nombres_de_autor(
    doc: &iroh_docs::api::Doc,
    blobs: &iroh_blobs::api::Store,
) -> HashMap<String, String> {
    use futures_lite::StreamExt;

    let mut out = HashMap::new();
    let Ok(entries) = doc
        .get_many(iroh_docs::store::Query::key_prefix(b"meta/peers/"))
        .await
    else {
        return out;
    };

    pin!(entries);
    while let Some(Ok(entry)) = entries.next().await {
        let Ok(content) = blobs.blobs().get_bytes(entry.content_hash()).await else {
            continue;
        };
        if let Ok(info) = serde_json::from_slice::<serde_json::Value>(&content) {
            if let Some(nombre) = info["display_name"].as_str() {
                out.insert(entry.author().to_string(), nombre.to_string());
            }
        }
    }
    out
}

/// Escribe reglas actualizadas al doc (solo host)
pub async fn write_rules(
    p2p: &P2pState,
    project_id: &str,
    rules: &SessionRules,
) -> Result<(), String> {
    let node_guard = p2p.node.read().await;
    let node = node_guard.as_ref().ok_or("No hay nodo P2P activo")?;
    let sessions = p2p.sessions.read().await;
    let session = sessions
        .get(project_id)
        .ok_or("No hay sesión P2P activa para este proyecto")?;

    let doc = node
        .docs
        .open(session.namespace_id)
        .await
        .map_err(|e| format!("Error abriendo doc: {}", e))?
        .ok_or("Documento no encontrado")?;

    let rules_json =
        serde_json::to_vec(rules).map_err(|e| format!("Error serializando rules: {}", e))?;

    doc.set_bytes(session.author_id, b"meta/rules".to_vec(), rules_json)
        .await
        .map_err(|e| format!("Error escribiendo rules: {}", e))?;

    Ok(())
}

/// Lee un blob con reintentos: la entrada del doc llega por gossip antes que su
/// contenido, así que el primer intento suele fallar.
async fn read_blob_with_retries(
    blobs: &iroh_blobs::api::Store,
    hash: iroh_blobs::Hash,
    attempts: u32,
) -> Option<Bytes> {
    for attempt in 0..attempts {
        if attempt > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        if let Ok(content) = blobs.blobs().get_bytes(hash).await {
            return Some(content);
        }
    }
    None
}

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as f64
}

/// Meta de imagen tal como viaja por el doc. `videoId`/`frameIndex` son lo que
/// permite al peer reconstruir a qué video pertenece cada fotograma.
fn image_meta_json(img: &ImageEntry) -> serde_json::Value {
    serde_json::json!({
        "id": img.id,
        "name": img.name,
        "file": img.file,
        "width": img.width,
        "height": img.height,
        "status": img.status,
        "subjectId": img.subject_id,
        "videoId": img.video_id,
        "frameIndex": img.frame_index,
    })
}

/// Meta de video tal como viaja por el doc (sin tracks, que van en su propia clave).
fn video_meta_json(video: &crate::store::project_file::VideoEntry) -> serde_json::Value {
    serde_json::json!({
        "id": video.id,
        "name": video.name,
        "file": video.file,
        "fpsExtraction": video.fps_extraction,
        "fpsOriginal": video.fps_original,
        "totalFrames": video.total_frames,
        "durationMs": video.duration_ms,
        "width": video.width,
        "height": video.height,
        "status": video.status,
        "subjectId": video.subject_id,
    })
}

/// Escribe el proyecto completo al iroh-doc (usado por el host al crear sesión)
pub async fn project_to_doc(
    p2p: &P2pState,
    project_id: &str,
    project: &ProjectFile,
    images_dir: &std::path::Path,
    app_handle: &tauri::AppHandle,
) -> Result<(), String> {
    let node_guard = p2p.node.read().await;
    let node = node_guard.as_ref().ok_or("No hay nodo P2P activo")?;
    let sessions = p2p.sessions.read().await;
    let session = sessions
        .get(project_id)
        .ok_or("No hay sesión P2P activa para este proyecto")?;

    let doc = node
        .docs
        .open(session.namespace_id)
        .await
        .map_err(|e| format!("Error abriendo doc: {}", e))?
        .ok_or("Documento no encontrado")?;

    let author = session.author_id;
    let blobs = &*node.blobs_store;

    // meta/project
    let meta = serde_json::json!({
        "name": project.name,
        "type": project.project_type,
        "version": project.version,
    });
    doc.set_bytes(
        author,
        b"meta/project".to_vec(),
        serde_json::to_vec(&meta).unwrap(),
    )
    .await
    .map_err(|e| format!("Error escribiendo meta: {}", e))?;

    // meta/peers/{node_id}
    let peer_info = serde_json::json!({
        "display_name": session.my_display_name,
        "role": "lead_researcher",
        "joined_at": std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as f64,
    });
    let peer_key = format!("meta/peers/{}", session.my_node_id);
    doc.set_bytes(
        author,
        peer_key.into_bytes(),
        serde_json::to_vec(&peer_info).unwrap(),
    )
    .await
    .map_err(|e| format!("Error escribiendo peer info: {}", e))?;

    // classes
    for class in &project.classes {
        let key = format!("classes/{}", class.id);
        let val = serde_json::to_vec(class).unwrap();
        doc.set_bytes(author, key.into_bytes(), val)
            .await
            .map_err(|e| format!("Error escribiendo clase: {}", e))?;
    }

    // videos: metadatos y tracks. Los fotogramas viajan como imágenes normales,
    // con `videoId`/`frameIndex` en su meta, porque sin ellos un peer no puede
    // anotar el video que la distribución de trabajo le asigna.
    for video in &project.videos {
        let key = format!("videos/{}/meta", video.id);
        let val = serde_json::to_vec(&video_meta_json(video)).unwrap();
        doc.set_bytes(author, key.into_bytes(), val)
            .await
            .map_err(|e| format!("Error escribiendo meta de video: {}", e))?;

        let tracks_key = format!("videos/{}/tracks", video.id);
        let tracks_json = serde_json::to_vec(&video.tracks).unwrap();
        doc.set_bytes(author, tracks_key.into_bytes(), tracks_json)
            .await
            .map_err(|e| format!("Error escribiendo tracks: {}", e))?;
    }

    // series temporales: metadatos, datos y anotaciones
    let timeseries_dir = images_dir
        .parent()
        .map(|p| p.join("timeseries"))
        .unwrap_or_else(|| std::path::PathBuf::from("timeseries"));
    for ts in &project.timeseries {
        let meta_key = format!("timeseries/{}/meta", ts.id);
        let meta_json = serde_json::json!({
            "id": ts.id,
            "name": ts.name,
            "status": ts.status,
        });
        doc.set_bytes(
            author,
            meta_key.into_bytes(),
            serde_json::to_vec(&meta_json).unwrap(),
        )
        .await
        .map_err(|e| format!("Error escribiendo meta de serie: {}", e))?;

        // Los datos viven en timeseries/{id}.json; el campo incrustado solo
        // existe en proyectos que aún no se han migrado.
        let data = match &ts.data {
            Some(d) => d.clone(),
            None => {
                let path = timeseries_dir.join(format!("{}.json", ts.id));
                crate::store::io::leer_ruta(&path)
                    .ok()
                    .and_then(|b| serde_json::from_slice(&b).ok())
                    .unwrap_or(serde_json::Value::Null)
            }
        };
        let data_key = format!("timeseries/{}/data", ts.id);
        doc.set_bytes(
            author,
            data_key.into_bytes(),
            serde_json::to_vec(&data).unwrap(),
        )
        .await
        .map_err(|e| format!("Error escribiendo datos de serie: {}", e))?;

        let annots_key = format!("timeseries/{}/annots", ts.id);
        doc.set_bytes(
            author,
            annots_key.into_bytes(),
            serde_json::to_vec(&ts.annotations).unwrap(),
        )
        .await
        .map_err(|e| format!("Error escribiendo anotaciones de serie: {}", e))?;
    }

    // images (incluye los fotogramas de video)
    let standalone_images: Vec<_> = project.images.iter().collect();
    let total_images = standalone_images.len();

    for (idx, img) in standalone_images.iter().enumerate() {
        let img_meta = image_meta_json(img);
        let meta_key = format!("images/{}/meta", img.id);
        doc.set_bytes(
            author,
            meta_key.into_bytes(),
            serde_json::to_vec(&img_meta).unwrap(),
        )
        .await
        .map_err(|e| format!("Error escribiendo img meta: {}", e))?;

        let annots_key = format!("images/{}/annots", img.id);
        let annots_json = serde_json::to_vec(&img.annotations).unwrap();
        doc.set_bytes(author, annots_key.into_bytes(), annots_json)
            .await
            .map_err(|e| format!("Error escribiendo anotaciones: {}", e))?;

        let img_path = images_dir.join(&img.file);
        if img_path.exists() {
            let blob_key: Bytes = format!("images/{}/blob", img.id).into_bytes().into();
            // CRITICAL: import_file returns ImportFileProgress which is a Stream+Future.
            // The first .await resolves Result<ImportFileProgress>.
            // The second .await drives the stream to completion, which:
            //   1. Imports the file into the blob store
            //   2. Writes the hash entry into the doc
            // Without the second .await, the doc entry is NEVER created.
            let outcome = doc
                .import_file(
                    blobs,
                    author,
                    blob_key,
                    &img_path,
                    iroh_blobs::api::blobs::ImportMode::Copy,
                )
                .await
                .map_err(|e| format!("Error iniciando import de blob {}: {}", img.id, e))?
                .await
                .map_err(|e| format!("Error completando import de blob {}: {}", img.id, e))?;
            log::info!(
                "Blob importado: {} ({} bytes, hash: {})",
                img.id,
                outcome.size,
                outcome.hash
            );
        }

        // Emitir progreso de export al frontend
        let _ = app_handle.emit(
            "p2p:export-progress",
            serde_json::json!({
                "current": idx + 1,
                "total": total_images,
                "imageName": img.name,
            }),
        );
    }

    log::info!(
        "Proyecto exportado al iroh-doc: {} imágenes con blobs",
        total_images
    );
    Ok(())
}

/// Fase 1: Reconstruye un ProjectFile desde un iroh-doc, solo metadata (sin descargar blobs de imágenes).
/// Las imágenes se crean con download_status = Some("pending").
/// Toma node, namespace_id, author_id directamente (no necesita sesión en el HashMap).
pub async fn doc_to_project_metadata(
    node: &Arc<IrohNode>,
    namespace_id: iroh_docs::NamespaceId,
    author_id: iroh_docs::AuthorId,
    target_dir: &std::path::Path,
) -> Result<ProjectFile, String> {
    let doc = node
        .docs
        .open(namespace_id)
        .await
        .map_err(|e| format!("Error abriendo doc: {}", e))?
        .ok_or("Documento no encontrado")?;

    let blobs: &iroh_blobs::api::Store = &node.blobs_store;

    // Las reglas deciden si esta sesión es cegada, y con ello si las capas ajenas
    // llegan siquiera a escribirse en el `project.json` local. Si no se pueden
    // leer, se asume lo más prudente: no cegado, replicación 1 —el comportamiento
    // de siempre— porque inventar un cegado que la sesión no pidió escondería
    // trabajo real.
    let reglas = read_rules_from_doc(node, namespace_id)
        .await
        .unwrap_or_default();

    // Nombre de cada autor, para poder leer las capas sin traducir ids a mano.
    let nombres_de_autor = leer_nombres_de_autor(&doc, blobs).await;

    // Leer meta/project
    let meta_entry = doc
        .get_one(iroh_docs::store::Query::key_exact(b"meta/project"))
        .await
        .map_err(|e| format!("Error leyendo meta: {}", e))?
        .ok_or("meta/project no encontrado en doc")?;

    let meta_bytes = read_entry_bytes(&meta_entry, blobs).await?;

    let meta: serde_json::Value = serde_json::from_slice(&meta_bytes)
        .map_err(|e| format!("Error deserializando meta: {}", e))?;

    let project_name = meta["name"].as_str().unwrap_or("P2P Project").to_string();
    let project_type = meta["type"]
        .as_str()
        .unwrap_or("object_detection")
        .to_string();
    let version = meta["version"].as_u64().unwrap_or(1) as u32;

    // Leer clases
    let mut classes: Vec<ClassDef> = Vec::new();
    let class_entries = doc
        .get_many(iroh_docs::store::Query::key_prefix(b"classes/"))
        .await
        .map_err(|e| format!("Error leyendo clases: {}", e))?;

    use futures_lite::StreamExt;
    pin!(class_entries);
    while let Some(entry) = class_entries.next().await {
        let entry = entry.map_err(|e| format!("Error en stream de clases: {}", e))?;
        let content = read_entry_bytes(&entry, blobs).await?;
        if let Ok(class) = serde_json::from_slice::<ClassDef>(&content) {
            classes.push(class);
        }
    }

    // Leer imágenes (solo meta + annots, sin blobs)
    let mut images: Vec<ImageEntry> = Vec::new();
    let img_entries = doc
        .get_many(iroh_docs::store::Query::key_prefix(b"images/"))
        .await
        .map_err(|e| format!("Error leyendo imágenes: {}", e))?;

    let mut img_data: HashMap<String, HashMap<String, Vec<u8>>> = HashMap::new();
    // Anotaciones por imagen y por autor: la lectura múltiple vive aquí.
    let mut annots_por_autor: HashMap<String, Vec<(String, Vec<u8>)>> = HashMap::new();
    pin!(img_entries);
    while let Some(entry) = img_entries.next().await {
        let entry = entry.map_err(|e| format!("Error en stream: {}", e))?;
        let key = String::from_utf8_lossy(entry.key()).to_string();

        let parts: Vec<&str> = key.split('/').collect();
        if parts.len() >= 3 && parts[0] == "images" && crate::store::state::id_de_proyecto_valido(parts[1]) {
            let img_id = parts[1].to_string();
            let field = parts[2].to_string();

            // Skip blobs y locks — solo metadata y anotaciones
            if field == "blob" || field == "lock" {
                continue;
            }

            let content = read_entry_bytes(&entry, blobs).await?;

            if field == "annots" {
                // Una entrada por autor bajo la misma clave. Meterlas en el mapa
                // por campo hacía que ganara la última del stream: la segunda
                // lectura pisaba a la primera y el desacuerdo desaparecía.
                annots_por_autor
                    .entry(img_id)
                    .or_default()
                    .push((entry.author().to_string(), content.to_vec()));
                continue;
            }

            img_data
                .entry(img_id)
                .or_default()
                .insert(field, content.to_vec());
        }
    }

    // Leer videos (meta + tracks)
    let mut video_data: HashMap<String, HashMap<String, Vec<u8>>> = HashMap::new();
    let video_entries = doc
        .get_many(iroh_docs::store::Query::key_prefix(b"videos/"))
        .await
        .map_err(|e| format!("Error leyendo videos: {}", e))?;

    pin!(video_entries);
    while let Some(entry) = video_entries.next().await {
        let entry = entry.map_err(|e| format!("Error en stream de videos: {}", e))?;
        let key = String::from_utf8_lossy(entry.key()).to_string();
        let parts: Vec<&str> = key.split('/').collect();
        if parts.len() >= 3 && parts[0] == "videos" && crate::store::state::id_de_proyecto_valido(parts[1]) {
            let content = read_entry_bytes(&entry, blobs).await?;
            video_data
                .entry(parts[1].to_string())
                .or_default()
                .insert(parts[2].to_string(), content.to_vec());
        }
    }

    // Leer series temporales (meta + data + annots)
    let mut ts_data: HashMap<String, HashMap<String, Vec<u8>>> = HashMap::new();
    let ts_entries = doc
        .get_many(iroh_docs::store::Query::key_prefix(b"timeseries/"))
        .await
        .map_err(|e| format!("Error leyendo series temporales: {}", e))?;

    pin!(ts_entries);
    while let Some(entry) = ts_entries.next().await {
        let entry = entry.map_err(|e| format!("Error en stream de series: {}", e))?;
        let key = String::from_utf8_lossy(entry.key()).to_string();
        let parts: Vec<&str> = key.split('/').collect();
        if parts.len() >= 3 && parts[0] == "timeseries" && crate::store::state::id_de_proyecto_valido(parts[1]) {
            let content = read_entry_bytes(&entry, blobs).await?;
            ts_data
                .entry(parts[1].to_string())
                .or_default()
                .insert(parts[2].to_string(), content.to_vec());
        }
    }

    // Crear directorio de imágenes
    let project_id = uuid::Uuid::new_v4().to_string();
    let project_dir = target_dir.join(&project_id);
    let images_dir = project_dir.join("images");
    let _ = std::fs::create_dir_all(&images_dir);

    for (img_id, fields) in &img_data {
        if let Some(meta_bytes) = fields.get("meta") {
            let meta: serde_json::Value = serde_json::from_slice(meta_bytes)
                .map_err(|e| format!("Error deserializando img meta: {}", e))?;

            let lecturas = crate::p2p::readings::agrupar_lecturas(
                annots_por_autor
                    .get(img_id)
                    .map(|v| v.as_slice())
                    .unwrap_or(&[]),
                &nombres_de_autor,
                &author_id.to_string(),
                reglas.blind,
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_millis() as f64,
            );
            let annots = lecturas.consolidada;

            let raw_file = meta["file"]
                .as_str()
                .unwrap_or(&format!("{}.jpg", img_id))
                .to_string();
            let file_name = sanitize_filename(&raw_file);

            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as f64;

            images.push(ImageEntry {
                id: img_id.clone(),
                name: meta["name"].as_str().unwrap_or("").to_string(),
                file: file_name,
                width: meta["width"].as_u64().unwrap_or(0) as u32,
                height: meta["height"].as_u64().unwrap_or(0) as u32,
                uploaded: now,
                annotated: if annots.is_empty() { None } else { Some(now) },
                status: meta["status"].as_str().unwrap_or("pending").to_string(),
                annotations: annots,
                subject_id: meta["subjectId"].as_str().map(|s| s.to_string()),
                video_id: meta["videoId"].as_str().map(|s| s.to_string()),
                frame_index: meta["frameIndex"].as_i64(),
                is_background: false,
                locked_by: None,
                lock_expires: None,
                download_status: Some("pending".to_string()),
                predictions: vec![],
                rejected: vec![],
                readings: lecturas.capas,
                // Los metadatos médicos no viajan por P2P todavía: el par que
                // recibe la imagen recibe el PNG renderizado, no la copia de 16
                // bits, así que no podría volver a ventanearla y declararlo sería
                // prometer una capacidad que no tiene.
                medical: None,
            });
        }
    }

    let total_images = images.len();

    // Reconstruir videos. El archivo de video en sí no viaja (son cientos de MB
    // y el peer anota sobre los fotogramas, no sobre el video): queda como
    // referencia y el video se marca listo porque sus fotogramas ya están.
    let mut videos: Vec<VideoEntry> = Vec::new();
    for (video_id, fields) in &video_data {
        let Some(meta_bytes) = fields.get("meta") else {
            continue;
        };
        let Ok(meta) = serde_json::from_slice::<serde_json::Value>(meta_bytes) else {
            continue;
        };

        let tracks: Vec<TrackEntry> = fields
            .get("tracks")
            .and_then(|b| serde_json::from_slice(b).ok())
            .unwrap_or_default();

        videos.push(VideoEntry {
            id: video_id.clone(),
            name: meta["name"].as_str().unwrap_or("").to_string(),
            subject_id: meta["subjectId"].as_str().map(|s| s.to_string()),
            file: sanitize_filename(meta["file"].as_str().unwrap_or("")),
            fps_extraction: meta["fpsExtraction"].as_f64().unwrap_or(5.0),
            fps_original: meta["fpsOriginal"].as_f64(),
            total_frames: meta["totalFrames"].as_i64().unwrap_or(0),
            duration_ms: meta["durationMs"].as_i64().unwrap_or(0),
            width: meta["width"].as_i64().unwrap_or(0),
            height: meta["height"].as_i64().unwrap_or(0),
            uploaded: now_ms(),
            status: meta["status"].as_str().unwrap_or("ready").to_string(),
            tracks,
        });
    }

    // Reconstruir series temporales
    let mut timeseries: Vec<TimeSeriesEntry> = Vec::new();
    for (ts_id, fields) in &ts_data {
        let Some(meta_bytes) = fields.get("meta") else {
            continue;
        };
        let Ok(meta) = serde_json::from_slice::<serde_json::Value>(meta_bytes) else {
            continue;
        };

        let data: serde_json::Value = fields
            .get("data")
            .and_then(|b| serde_json::from_slice(b).ok())
            .unwrap_or(serde_json::Value::Null);

        let annotations: Vec<TsAnnotationEntry> = fields
            .get("annots")
            .and_then(|b| serde_json::from_slice(b).ok())
            .unwrap_or_default();

        let annotated = if annotations.is_empty() {
            None
        } else {
            Some(now_ms())
        };
        let (point_count, series_count, columns) = crate::store::timeseries::describe_data(&data);

        // Los datos van a su propio archivo, igual que en un proyecto local.
        let ts_dir = project_dir.join("timeseries");
        if std::fs::create_dir_all(&ts_dir).is_ok() {
            let path = ts_dir.join(format!("{}.json", ts_id));
            if let Ok(bytes) = serde_json::to_vec(&data) {
                let _ = std::fs::write(path, bytes);
            }
        }

        timeseries.push(TimeSeriesEntry {
            id: ts_id.clone(),
            name: meta["name"].as_str().unwrap_or("").to_string(),
            subject_id: meta["subjectId"].as_str().map(|s| s.to_string()),
            data: None,
            point_count,
            series_count,
            columns,
            annotations,
            uploaded: now_ms(),
            annotated,
            status: meta["status"].as_str().unwrap_or("pending").to_string(),
        });
    }

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as f64;

    let p2p_download = if total_images > 0 {
        Some(crate::store::project_file::P2pDownloadStatus {
            total_images,
            downloaded_images: 0,
        })
    } else {
        None
    };

    Ok(ProjectFile {
        version,
        id: project_id,
        name: project_name,
        project_type,
        classes,
        created: now,
        updated: now,
        images,
        timeseries,
        videos,
        training_jobs: vec![],
        tabular_data: vec![],
        audio: vec![],
        p2p: None,
        p2p_download,
        inference_models: vec![],
        folder: None,
        tts_sentences: vec![],
        image_format: "jpg".to_string(),
        webp_quality_preset: "high".to_string(),
        split_policy: None,
        study_protocol: None,
        augmentation: None,
        domain: None,
    })
}

/// Fase 2: Descarga blobs de imágenes pendientes uno a uno en background.
/// Emite eventos de progreso y actualiza cada ImageEntry al completar.
/// Incluye espera inicial para que iroh sincronice los blobs y retries por imagen.
pub async fn download_project_images(
    p2p: &P2pState,
    app_state: &crate::store::state::AppState,
    project_id: &str,
    app_handle: &tauri::AppHandle,
) -> Result<(), String> {
    // Leer las imágenes pendientes
    let pending_images: Vec<(String, String)> = app_state.with_project(project_id, |pf| {
        pf.images
            .iter()
            .filter(|i| i.download_status.as_deref() == Some("pending"))
            .map(|i| (i.id.clone(), i.file.clone()))
            .collect()
    })?;

    if pending_images.is_empty() {
        return Ok(());
    }

    let total = pending_images.len();
    let images_dir = app_state.project_images_dir(project_id)?;
    let _ = std::fs::create_dir_all(&images_dir);

    // Obtener doc y blobs del p2p state
    let (namespace_id, node) = {
        let node_guard = p2p.node.read().await;
        let node = node_guard.as_ref().ok_or("No hay nodo P2P activo")?.clone();
        let sessions = p2p.sessions.read().await;
        let session = sessions
            .get(project_id)
            .ok_or("No hay sesión P2P activa para este proyecto")?;
        (session.namespace_id, node)
    };

    let doc = node
        .docs
        .open(namespace_id)
        .await
        .map_err(|e| format!("Error abriendo doc: {}", e))?
        .ok_or("Documento no encontrado")?;

    let blobs: &iroh_blobs::api::Store = &node.blobs_store;

    // Recopilar endpoints de todos los peers conocidos para descarga
    let mut peer_endpoints: Vec<iroh::EndpointId> = Vec::new();
    // Host primero (prioridad)
    if let Ok(Some(entry)) = doc
        .get_one(iroh_docs::store::Query::key_exact(b"meta/host_node_id"))
        .await
    {
        if let Ok(bytes) = read_entry_bytes(&entry, blobs).await {
            if let Ok(id) = String::from_utf8_lossy(&bytes).parse::<iroh::EndpointId>() {
                peer_endpoints.push(id);
            }
        }
    }
    // También incluir otros peers del doc
    if let Ok(peer_entries) = doc
        .get_many(iroh_docs::store::Query::key_prefix(b"meta/peers/"))
        .await
    {
        use futures_lite::StreamExt;
        tokio::pin!(peer_entries);
        while let Some(Ok(entry)) = peer_entries.next().await {
            let key_str = String::from_utf8_lossy(entry.key()).to_string();
            if let Some(node_id_str) = key_str.strip_prefix("meta/peers/") {
                if let Ok(id) = node_id_str.parse::<iroh::EndpointId>() {
                    if !peer_endpoints.contains(&id) {
                        peer_endpoints.push(id);
                    }
                }
            }
        }
    }

    if peer_endpoints.is_empty() {
        return Err("No se encontraron peers para descargar blobs".to_string());
    }

    // Crear downloader para descarga explícita de blobs
    let downloader = blobs.downloader(&node.endpoint);
    log::info!(
        "Downloader creado para {} imágenes desde {} peers",
        total,
        peer_endpoints.len()
    );

    let mut downloaded = 0;
    let max_retries: u32 = 8;
    let retry_delay = std::time::Duration::from_secs(3);

    for (img_id, file_name) in &pending_images {
        let file_name = sanitize_filename(file_name);
        let file_name = &file_name;
        let blob_key = format!("images/{}/blob", img_id);

        let mut success = false;
        for attempt in 0..max_retries {
            if attempt > 0 {
                log::info!(
                    "Reintento {}/{} para imagen {}",
                    attempt + 1,
                    max_retries,
                    img_id
                );
                tokio::time::sleep(retry_delay).await;
            }

            let entry = match doc
                .get_one(iroh_docs::store::Query::key_exact(blob_key.as_bytes()))
                .await
            {
                Ok(Some(entry)) => entry,
                Ok(None) => {
                    log::warn!(
                        "Blob entry no encontrado para imagen {} (intento {})",
                        img_id,
                        attempt + 1
                    );
                    continue;
                }
                Err(e) => {
                    log::warn!(
                        "Error buscando blob {} (intento {}): {}",
                        img_id,
                        attempt + 1,
                        e
                    );
                    continue;
                }
            };

            let hash = entry.content_hash();

            // Descargar el blob desde cualquier peer disponible
            if let Err(e) = downloader.download(hash, peer_endpoints.clone()).await {
                log::warn!(
                    "Error descargando blob {} (intento {}): {}",
                    img_id,
                    attempt + 1,
                    e
                );
                continue;
            }

            // Leer el blob ya disponible localmente
            match blobs.blobs().get_bytes(hash).await {
                Ok(blob_data) => {
                    let dest = images_dir.join(file_name);
                    let tmp_dest = images_dir.join(format!("{}.tmp", file_name));
                    // Lo que llega del par entra al proyecto: si está cifrado,
                    // entra cifrado. Se cifra contra la ruta final porque la
                    // clave del archivo se deriva de ella.
                    let blob_data = match crate::store::io::cifrar_para_ruta(&dest, &blob_data) {
                        Ok(b) => b,
                        Err(e) => {
                            log::warn!("No se pudo cifrar la imagen {}: {}", img_id, e);
                            continue;
                        }
                    };
                    if let Err(e) = std::fs::write(&tmp_dest, &blob_data) {
                        log::warn!("Error escribiendo imagen tmp {}: {}", img_id, e);
                        continue;
                    }
                    if let Err(e) = std::fs::rename(&tmp_dest, &dest) {
                        log::warn!("Error renombrando imagen {}: {}", img_id, e);
                        continue;
                    }
                    success = true;
                    break;
                }
                Err(e) => {
                    log::warn!(
                        "Error leyendo blob local {} (intento {}): {}",
                        img_id,
                        attempt + 1,
                        e
                    );
                    continue;
                }
            }
        }

        if !success {
            log::warn!(
                "No se pudo descargar imagen {} después de {} intentos",
                img_id,
                max_retries
            );
            let _ = app_handle.emit(
                "p2p:download-error",
                serde_json::json!({
                    "projectId": project_id,
                    "imageId": img_id,
                    "error": format!("Falló después de {} intentos", max_retries),
                }),
            );
            continue;
        }

        // Actualizar ImageEntry: download_status = None
        let img_id_clone = img_id.clone();
        let _ = app_state.with_project_mut(project_id, |pf| {
            if let Some(img) = pf.images.iter_mut().find(|i| i.id == img_id_clone) {
                img.download_status = None;
            }
            if let Some(ref mut dl) = pf.p2p_download {
                dl.downloaded_images += 1;
            }
        });

        downloaded += 1;
        let _ = app_handle.emit(
            "p2p:download-progress",
            serde_json::json!({
                "projectId": project_id,
                "current": downloaded,
                "total": total,
            }),
        );
    }

    // Solo limpiar p2p_download si se descargaron TODAS las imágenes
    if downloaded == total {
        let _ = app_state.with_project_mut(project_id, |pf| {
            pf.p2p_download = None;
        });

        let _ = app_handle.emit(
            "p2p:download-complete",
            serde_json::json!({
                "projectId": project_id,
            }),
        );

        log::info!(
            "Descarga P2P completada: {}/{} imágenes para proyecto {}",
            downloaded,
            total,
            project_id
        );
    } else {
        log::warn!(
            "Descarga P2P parcial: {}/{} imágenes para proyecto {}. Las pendientes se reintentarán al reiniciar.",
            downloaded, total, project_id
        );
        // Emitir progreso final para que el frontend actualice el banner
        let _ = app_handle.emit(
            "p2p:download-progress",
            serde_json::json!({
                "projectId": project_id,
                "current": downloaded,
                "total": total,
            }),
        );
    }

    Ok(())
}

/// Envía un dato para aprobación
pub async fn submit_data_for_approval(
    p2p: &P2pState,
    project_id: &str,
    item_id: &str,
    item_type: &str,
) -> Result<(), String> {
    let node_guard = p2p.node.read().await;
    let node = node_guard.as_ref().ok_or("No hay nodo P2P activo")?;
    let sessions = p2p.sessions.read().await;
    let session = sessions
        .get(project_id)
        .ok_or("No hay sesión P2P activa para este proyecto")?;

    let doc = node
        .docs
        .open(session.namespace_id)
        .await
        .map_err(|e| format!("Error abriendo doc: {}", e))?
        .ok_or("Documento no encontrado")?;

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as f64;

    let approval = super::PendingApproval {
        item_id: item_id.to_string(),
        item_type: item_type.to_string(),
        submitted_by: session.my_node_id.clone(),
        submitted_by_name: session.my_display_name.clone(),
        submitted_at: now,
        status: super::ApprovalStatus::Pending,
    };

    let key = format!("approval/{}", item_id);
    let json = serde_json::to_vec(&approval)
        .map_err(|e| format!("Error serializando aprobación: {}", e))?;

    doc.set_bytes(session.author_id, key.into_bytes(), json)
        .await
        .map_err(|e| format!("Error escribiendo aprobación: {}", e))?;

    Ok(())
}

/// Aprueba un dato pendiente
pub async fn approve_data(p2p: &P2pState, project_id: &str, item_id: &str) -> Result<(), String> {
    update_approval_status(p2p, project_id, item_id, super::ApprovalStatus::Approved).await
}

/// Rechaza un dato pendiente
pub async fn reject_data(p2p: &P2pState, project_id: &str, item_id: &str) -> Result<(), String> {
    update_approval_status(p2p, project_id, item_id, super::ApprovalStatus::Rejected).await
}

/// Helper interno para cambiar el estado de aprobación
async fn update_approval_status(
    p2p: &P2pState,
    project_id: &str,
    item_id: &str,
    new_status: super::ApprovalStatus,
) -> Result<(), String> {
    let node_guard = p2p.node.read().await;
    let node = node_guard.as_ref().ok_or("No hay nodo P2P activo")?;
    let sessions = p2p.sessions.read().await;
    let session = sessions
        .get(project_id)
        .ok_or("No hay sesión P2P activa para este proyecto")?;

    if !session.role.can_manage() {
        return Err("Solo el investigador principal puede aprobar/rechazar datos".to_string());
    }

    let doc = node
        .docs
        .open(session.namespace_id)
        .await
        .map_err(|e| format!("Error abriendo doc: {}", e))?
        .ok_or("Documento no encontrado")?;

    let blobs: &iroh_blobs::api::Store = &node.blobs_store;
    let key = format!("approval/{}", item_id);

    let entry = doc
        .get_one(iroh_docs::store::Query::key_exact(key.as_bytes()))
        .await
        .map_err(|e| format!("Error leyendo aprobación: {}", e))?
        .ok_or("Aprobación no encontrada")?;

    let content = read_entry_bytes(&entry, blobs).await?;
    let mut approval: super::PendingApproval = serde_json::from_slice(&content)
        .map_err(|e| format!("Error deserializando aprobación: {}", e))?;

    approval.status = new_status;

    let json = serde_json::to_vec(&approval)
        .map_err(|e| format!("Error serializando aprobación: {}", e))?;

    doc.set_bytes(session.author_id, key.into_bytes(), json)
        .await
        .map_err(|e| format!("Error actualizando aprobación: {}", e))?;

    Ok(())
}

/// Lista todas las aprobaciones pendientes
pub async fn list_pending_approvals(
    p2p: &P2pState,
    project_id: &str,
) -> Result<Vec<super::PendingApproval>, String> {
    let node_guard = p2p.node.read().await;
    let node = node_guard.as_ref().ok_or("No hay nodo P2P activo")?;
    let sessions = p2p.sessions.read().await;
    let session = sessions
        .get(project_id)
        .ok_or("No hay sesión P2P activa para este proyecto")?;

    let doc = node
        .docs
        .open(session.namespace_id)
        .await
        .map_err(|e| format!("Error abriendo doc: {}", e))?
        .ok_or("Documento no encontrado")?;

    let blobs: &iroh_blobs::api::Store = &node.blobs_store;

    let entries = doc
        .get_many(iroh_docs::store::Query::key_prefix(b"approval/"))
        .await
        .map_err(|e| format!("Error leyendo aprobaciones: {}", e))?;

    use futures_lite::StreamExt;
    pin!(entries);

    let mut approvals = Vec::new();
    while let Some(entry) = entries.next().await {
        let entry = entry.map_err(|e| format!("Error en stream: {}", e))?;
        let content = read_entry_bytes(&entry, blobs).await?;
        if let Ok(approval) = serde_json::from_slice::<super::PendingApproval>(&content) {
            approvals.push(approval);
        }
    }

    Ok(approvals)
}

/// Sincroniza una imagen nueva al iroh-doc (meta + annots + blob)
/// Usado cuando un colaborador sube una imagen y necesita propagarla a otros peers.
pub async fn sync_new_image_to_doc(
    p2p: &P2pState,
    project_id: &str,
    image: &ImageEntry,
    image_path: &std::path::Path,
) -> Result<(), String> {
    let image_id = image.id.as_str();
    let annotations = image.annotations.as_slice();

    let node_guard = p2p.node.read().await;
    let node = node_guard.as_ref().ok_or("No hay nodo P2P activo")?;
    let sessions = p2p.sessions.read().await;
    let session = sessions
        .get(project_id)
        .ok_or("No hay sesión P2P activa para este proyecto")?;

    let doc = node
        .docs
        .open(session.namespace_id)
        .await
        .map_err(|e| format!("Error abriendo doc: {}", e))?
        .ok_or("Documento no encontrado")?;

    let author = session.author_id;
    let blobs = &*node.blobs_store;

    // Escribir metadata de la imagen
    let img_meta = serde_json::json!({
        "id": image_id,
        "name": image.name,
        "file": image.file,
        "width": image.width,
        "height": image.height,
        "status": image.status,
    });
    let meta_key = format!("images/{}/meta", image_id);
    doc.set_bytes(
        author,
        meta_key.into_bytes(),
        serde_json::to_vec(&img_meta).unwrap(),
    )
    .await
    .map_err(|e| format!("Error escribiendo img meta: {}", e))?;

    // Escribir anotaciones
    let annots_key = format!("images/{}/annots", image_id);
    let annots_json = serde_json::to_vec(annotations).unwrap();
    doc.set_bytes(author, annots_key.into_bytes(), annots_json)
        .await
        .map_err(|e| format!("Error escribiendo anotaciones: {}", e))?;

    // Importar blob (archivo de imagen)
    if image_path.exists() {
        let blob_key: Bytes = format!("images/{}/blob", image_id).into_bytes().into();
        let outcome = doc
            .import_file(
                blobs,
                author,
                blob_key,
                image_path,
                iroh_blobs::api::blobs::ImportMode::Copy,
            )
            .await
            .map_err(|e| format!("Error iniciando import de blob {}: {}", image_id, e))?
            .await
            .map_err(|e| format!("Error completando import de blob {}: {}", image_id, e))?;
        log::info!(
            "Imagen sincronizada al doc P2P: {} ({} bytes, hash: {})",
            image_id,
            outcome.size,
            outcome.hash
        );
    }

    Ok(())
}

/// Descarga el blob de una sola imagen desde peers remotos
async fn download_single_image(
    project_id: String,
    image_id: String,
    file_name: String,
    app_handle: tauri::AppHandle,
) {
    let file_name = sanitize_filename(&file_name);
    let p2p = app_handle.state::<P2pState>();
    let app_state = app_handle.state::<crate::store::state::AppState>();

    let images_dir = match app_state.project_images_dir(&project_id) {
        Ok(d) => d,
        Err(e) => {
            log::warn!("Error obteniendo directorio de imágenes: {}", e);
            return;
        }
    };
    let _ = std::fs::create_dir_all(&images_dir);

    let (namespace_id, node) = {
        let node_guard = p2p.node.read().await;
        let node = match node_guard.as_ref() {
            Some(n) => n.clone(),
            None => return,
        };
        let sessions = p2p.sessions.read().await;
        let session = match sessions.get(&*project_id) {
            Some(s) => (s.namespace_id, node.clone()),
            None => return,
        };
        session
    };

    let doc = match node.docs.open(namespace_id).await {
        Ok(Some(doc)) => doc,
        _ => return,
    };

    let blobs: &iroh_blobs::api::Store = &node.blobs_store;
    let blob_key = format!("images/{}/blob", image_id);

    // Recopilar endpoints de todos los peers conocidos para descarga
    let mut peer_endpoints: Vec<iroh::EndpointId> = Vec::new();
    // Intentar host primero
    if let Ok(Some(entry)) = doc
        .get_one(iroh_docs::store::Query::key_exact(b"meta/host_node_id"))
        .await
    {
        if let Ok(bytes) = read_entry_bytes(&entry, blobs).await {
            if let Ok(id) = String::from_utf8_lossy(&bytes).parse::<iroh::EndpointId>() {
                peer_endpoints.push(id);
            }
        }
    }
    // También incluir otros peers del doc
    if let Ok(peer_entries) = doc
        .get_many(iroh_docs::store::Query::key_prefix(b"meta/peers/"))
        .await
    {
        use futures_lite::StreamExt;
        tokio::pin!(peer_entries);
        while let Some(Ok(entry)) = peer_entries.next().await {
            let key = String::from_utf8_lossy(entry.key()).to_string();
            if let Some(node_id_str) = key.strip_prefix("meta/peers/") {
                if let Ok(id) = node_id_str.parse::<iroh::EndpointId>() {
                    if !peer_endpoints.contains(&id) {
                        peer_endpoints.push(id);
                    }
                }
            }
        }
    }

    let downloader = blobs.downloader(&node.endpoint);
    let max_retries: u32 = 8;
    let retry_delay = std::time::Duration::from_secs(3);

    for attempt in 0..max_retries {
        if attempt > 0 {
            tokio::time::sleep(retry_delay).await;
        }

        let entry = match doc
            .get_one(iroh_docs::store::Query::key_exact(blob_key.as_bytes()))
            .await
        {
            Ok(Some(entry)) => entry,
            _ => {
                log::warn!(
                    "Blob entry no encontrado para imagen {} (intento {})",
                    image_id,
                    attempt + 1
                );
                continue;
            }
        };

        let hash = entry.content_hash();

        // El blob puede ya estar local: la política de descarga por defecto del doc
        // (EverythingExcept) baja el contenido automáticamente al sincronizar la entrada.
        // Por eso intentamos leerlo primero; solo si falta lo pedimos explícitamente.
        // (Antes se hacía `continue` ante un error de download aunque el blob ya
        // estuviera en el store, dejando la imagen como "pending" para siempre.)
        let mut blob_opt = blobs.blobs().get_bytes(hash).await.ok();
        if blob_opt.is_none() {
            if let Err(e) = downloader.download(hash, peer_endpoints.clone()).await {
                log::warn!(
                    "Error descargando blob {} (intento {}): {}",
                    image_id,
                    attempt + 1,
                    e
                );
            }
            blob_opt = blobs.blobs().get_bytes(hash).await.ok();
        }

        match blob_opt {
            Some(blob_data) => {
                let dest = images_dir.join(&file_name);
                let tmp_dest = images_dir.join(format!("{}.tmp", file_name));
                // Cifrada contra la ruta final si el proyecto local lo está.
                let Ok(blob_data) = crate::store::io::cifrar_para_ruta(&dest, &blob_data) else {
                    continue;
                };
                if std::fs::write(&tmp_dest, &blob_data).is_err() {
                    continue;
                }
                if std::fs::rename(&tmp_dest, &dest).is_err() {
                    continue;
                }

                // Actualizar download_status
                let img_id = image_id.clone();
                let _ = app_state.with_project_mut(&project_id, |pf| {
                    if let Some(img) = pf.images.iter_mut().find(|i| i.id == img_id) {
                        img.download_status = None;
                    }
                });
                let _ = app_handle.emit(
                    "db:images-changed",
                    serde_json::json!({
                        "projectId": &*project_id,
                        "action": "updated",
                        "imageIds": [&image_id],
                    }),
                );
                log::info!(
                    "Imagen P2P descargada: {} ({} bytes)",
                    image_id,
                    blob_data.len()
                );
                return;
            }
            None => {
                log::warn!(
                    "Blob {} aún no disponible (intento {})",
                    image_id,
                    attempt + 1
                );
                continue;
            }
        }
    }

    log::warn!(
        "No se pudo descargar imagen {} después de {} intentos",
        image_id,
        max_retries
    );
}

/// Sincroniza anotaciones locales al iroh-doc
pub async fn sync_annotations_to_doc(
    p2p: &P2pState,
    project_id: &str,
    image_id: &str,
    annotations: &[AnnotationEntry],
) -> Result<(), String> {
    let node_guard = p2p.node.read().await;
    let node = node_guard.as_ref().ok_or("No hay nodo P2P activo")?;
    let sessions = p2p.sessions.read().await;
    let session = sessions
        .get(project_id)
        .ok_or("No hay sesión P2P activa para este proyecto")?;

    let doc = node
        .docs
        .open(session.namespace_id)
        .await
        .map_err(|e| format!("Error abriendo doc: {}", e))?
        .ok_or("Documento no encontrado")?;

    let key = format!("images/{}/annots", image_id);
    let annots_json = serde_json::to_vec(annotations)
        .map_err(|e| format!("Error serializando anotaciones: {}", e))?;

    doc.set_bytes(session.author_id, key.into_bytes(), annots_json)
        .await
        .map_err(|e| format!("Error escribiendo anotaciones: {}", e))?;

    Ok(())
}

/// Publica al doc los tracks de un video. Se manda la lista completa: un track
/// es pequeño y así el estado del video converge sin resolver conflictos por
/// keyframe.
pub async fn sync_tracks_to_doc(
    p2p: &P2pState,
    project_id: &str,
    video_id: &str,
    tracks: &[TrackEntry],
) -> Result<(), String> {
    let node_guard = p2p.node.read().await;
    let node = node_guard.as_ref().ok_or("No hay nodo P2P activo")?;
    let sessions = p2p.sessions.read().await;
    let session = sessions
        .get(project_id)
        .ok_or("No hay sesión P2P activa para este proyecto")?;

    let doc = node
        .docs
        .open(session.namespace_id)
        .await
        .map_err(|e| format!("Error abriendo doc: {}", e))?
        .ok_or("Documento no encontrado")?;

    let key = format!("videos/{}/tracks", video_id);
    let json =
        serde_json::to_vec(tracks).map_err(|e| format!("Error serializando tracks: {}", e))?;

    doc.set_bytes(session.author_id, key.into_bytes(), json)
        .await
        .map_err(|e| format!("Error escribiendo tracks: {}", e))?;

    Ok(())
}

/// Publica al doc las anotaciones de una serie temporal.
pub async fn sync_ts_annotations_to_doc(
    p2p: &P2pState,
    project_id: &str,
    ts_id: &str,
    annotations: &[TsAnnotationEntry],
) -> Result<(), String> {
    let node_guard = p2p.node.read().await;
    let node = node_guard.as_ref().ok_or("No hay nodo P2P activo")?;
    let sessions = p2p.sessions.read().await;
    let session = sessions
        .get(project_id)
        .ok_or("No hay sesión P2P activa para este proyecto")?;

    let doc = node
        .docs
        .open(session.namespace_id)
        .await
        .map_err(|e| format!("Error abriendo doc: {}", e))?
        .ok_or("Documento no encontrado")?;

    let key = format!("timeseries/{}/annots", ts_id);
    let json = serde_json::to_vec(annotations)
        .map_err(|e| format!("Error serializando anotaciones de serie: {}", e))?;

    doc.set_bytes(session.author_id, key.into_bytes(), json)
        .await
        .map_err(|e| format!("Error escribiendo anotaciones de serie: {}", e))?;

    Ok(())
}

/// Publica al doc una serie temporal completa (meta + datos + anotaciones).
pub async fn sync_new_timeseries_to_doc(
    p2p: &P2pState,
    project_id: &str,
    ts: &TimeSeriesEntry,
    data: &serde_json::Value,
) -> Result<(), String> {
    let node_guard = p2p.node.read().await;
    let node = node_guard.as_ref().ok_or("No hay nodo P2P activo")?;
    let sessions = p2p.sessions.read().await;
    let session = sessions
        .get(project_id)
        .ok_or("No hay sesión P2P activa para este proyecto")?;

    let doc = node
        .docs
        .open(session.namespace_id)
        .await
        .map_err(|e| format!("Error abriendo doc: {}", e))?
        .ok_or("Documento no encontrado")?;

    let author = session.author_id;

    let meta = serde_json::json!({
        "id": ts.id,
        "name": ts.name,
        "status": ts.status,
    });
    doc.set_bytes(
        author,
        format!("timeseries/{}/meta", ts.id).into_bytes(),
        serde_json::to_vec(&meta).unwrap(),
    )
    .await
    .map_err(|e| format!("Error escribiendo meta de serie: {}", e))?;

    doc.set_bytes(
        author,
        format!("timeseries/{}/data", ts.id).into_bytes(),
        serde_json::to_vec(data).unwrap(),
    )
    .await
    .map_err(|e| format!("Error escribiendo datos de serie: {}", e))?;

    doc.set_bytes(
        author,
        format!("timeseries/{}/annots", ts.id).into_bytes(),
        serde_json::to_vec(&ts.annotations).unwrap(),
    )
    .await
    .map_err(|e| format!("Error escribiendo anotaciones de serie: {}", e))?;

    Ok(())
}

/// Lee peers existentes del doc y emite eventos p2p:peer-joined para cada uno (excepto self)
pub async fn emit_existing_peers(
    namespace_id: iroh_docs::NamespaceId,
    docs: &iroh_docs::protocol::Docs,
    blobs_store: &iroh_blobs::store::fs::FsStore,
    app_handle: &tauri::AppHandle,
    my_node_id: &str,
    project_id: &str,
) {
    let doc = match docs.open(namespace_id).await {
        Ok(Some(doc)) => doc,
        _ => return,
    };

    let blobs: &iroh_blobs::api::Store = blobs_store;
    let peer_entries = match doc
        .get_many(iroh_docs::store::Query::key_prefix(b"meta/peers/"))
        .await
    {
        Ok(entries) => entries,
        Err(_) => return,
    };

    use futures_lite::StreamExt;
    pin!(peer_entries);
    while let Some(Ok(entry)) = peer_entries.next().await {
        let key = String::from_utf8_lossy(entry.key()).to_string();
        let node_id = match key.strip_prefix("meta/peers/") {
            Some(id) if !id.is_empty() && id != my_node_id => id,
            _ => continue,
        };
        if let Ok(content) = read_entry_bytes(&entry, blobs).await {
            if let Ok(peer_info) = serde_json::from_slice::<serde_json::Value>(&content) {
                // Ignorar peers que ya salieron
                if peer_info.get("left").and_then(|v| v.as_bool()) == Some(true) {
                    continue;
                }
                let _ = app_handle.emit(
                    "p2p:peer-joined",
                    serde_json::json!({
                        "projectId": project_id,
                        "nodeId": node_id,
                        "displayName": peer_info["display_name"],
                        "role": peer_info["role"],
                        "lastSeen": peer_info["last_seen"],
                    }),
                );
            }
        }
    }
}

/// Inicia el watcher de cambios remotos en el iroh-doc
pub fn start_doc_watcher(
    namespace_id: iroh_docs::NamespaceId,
    project_id: String,
    docs: iroh_docs::protocol::Docs,
    blobs_store: iroh_blobs::store::fs::FsStore,
    app_handle: tauri::AppHandle,
) {
    tokio::spawn(async move {
        let doc = match docs.open(namespace_id).await {
            Ok(Some(doc)) => doc,
            _ => {
                log::warn!("No se pudo abrir doc para watcher");
                return;
            }
        };

        let events = match doc.subscribe().await {
            Ok(events) => events,
            Err(e) => {
                log::warn!("Error suscribiéndose a cambios: {}", e);
                return;
            }
        };

        use futures_lite::StreamExt;
        let blobs: &iroh_blobs::api::Store = &blobs_store;

        tokio::pin!(events);
        while let Some(event) = events.next().await {
            match event {
                Ok(iroh_docs::engine::LiveEvent::InsertRemote { entry, from, .. }) => {
                    let key = String::from_utf8_lossy(entry.key()).to_string();
                    log::info!("Cambio remoto recibido: key={}", key);

                    if key.starts_with("images/") && key.ends_with("/meta") {
                        // Nueva imagen subida por un peer remoto
                        let parts: Vec<&str> = key.split('/').collect();
                        if parts.len() == 3 && !project_id.is_empty() && crate::store::state::id_de_proyecto_valido(parts[1]) {
                            let image_id = parts[1].to_string();
                            // Procesar en una tarea aparte con reintentos: el contenido de la
                            // entrada `meta` (la entrada llega por gossip antes que su blob) puede
                            // no estar disponible en el instante del evento. Antes se leía una sola
                            // vez sin reintentos y la imagen nueva se descartaba para siempre
                            // (solo aparecía al reconectar). No bloquear el loop principal del watcher.
                            let content_hash = entry.content_hash();
                            let pid = project_id.clone();
                            let ah = app_handle.clone();
                            let bs = blobs_store.clone();
                            tokio::spawn(async move {
                                let blobs: &iroh_blobs::api::Store = &bs;
                                let mut content_opt = None;
                                for attempt in 0..10u32 {
                                    if attempt > 0 {
                                        tokio::time::sleep(std::time::Duration::from_millis(300))
                                            .await;
                                    }
                                    if let Ok(c) = blobs.blobs().get_bytes(content_hash).await {
                                        content_opt = Some(c);
                                        break;
                                    }
                                }
                                let content = match content_opt {
                                    Some(c) => c,
                                    None => {
                                        log::warn!(
                                            "No se pudo leer meta de imagen {} tras reintentos",
                                            image_id
                                        );
                                        return;
                                    }
                                };
                                let img_meta =
                                    match serde_json::from_slice::<serde_json::Value>(&content) {
                                        Ok(m) => m,
                                        Err(_) => return,
                                    };
                                let app_state = ah.state::<crate::store::state::AppState>();

                                // Verificar si la imagen ya existe localmente
                                let iid = image_id.clone();
                                let exists = app_state
                                    .with_project(&pid, |pf| pf.images.iter().any(|i| i.id == iid))
                                    .unwrap_or(true);
                                if exists {
                                    return;
                                }

                                let file_name =
                                    sanitize_filename(img_meta["file"].as_str().unwrap_or(""));
                                let img_name = img_meta["name"].as_str().unwrap_or("").to_string();
                                let width = img_meta["width"].as_u64().unwrap_or(0) as u32;
                                let height = img_meta["height"].as_u64().unwrap_or(0) as u32;

                                let now = std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .unwrap()
                                    .as_millis() as f64;

                                let new_entry = ImageEntry {
                                    id: image_id.clone(),
                                    name: img_name,
                                    subject_id: img_meta["subjectId"]
                                        .as_str()
                                        .map(|s| s.to_string()),
                                    file: file_name.clone(),
                                    width,
                                    height,
                                    uploaded: now,
                                    annotated: None,
                                    status: img_meta["status"]
                                        .as_str()
                                        .unwrap_or("pending")
                                        .to_string(),
                                    annotations: vec![],
                                    video_id: img_meta["videoId"].as_str().map(|s| s.to_string()),
                                    frame_index: img_meta["frameIndex"].as_i64(),
                                    is_background: false,
                                    locked_by: None,
                                    lock_expires: None,
                                    download_status: Some("pending".to_string()),
                                    predictions: vec![],
                                    rejected: vec![],
                                    readings: vec![],
                                    medical: None,
                                };

                                let _ = app_state.with_project_mut(&pid, |pf| {
                                    pf.images.push(new_entry);
                                    pf.updated = now;
                                });

                                let _ = ah.emit(
                                    "db:images-changed",
                                    serde_json::json!({
                                        "projectId": &pid,
                                        "action": "added",
                                        "imageIds": [&image_id],
                                    }),
                                );
                                log::info!(
                                    "Nueva imagen remota agregada: {} en proyecto {}",
                                    image_id,
                                    pid
                                );

                                // Descargar blob en background
                                download_single_image(
                                    pid.clone(),
                                    image_id.clone(),
                                    file_name,
                                    ah.clone(),
                                )
                                .await;
                            });
                        }
                    } else if key.starts_with("videos/") && key.ends_with("/tracks") {
                        // Tracks de video modificados por un peer remoto. Se
                        // reemplaza la lista completa: es lo que publica el otro
                        // lado y evita fusionar keyframe a keyframe.
                        let parts: Vec<&str> = key.split('/').collect();
                        // El id viene de la clave que escribió el par: sin separadores
                        // ni `..` antes de usarlo en una ruta.
                        if parts.len() == 3 && crate::store::state::id_de_proyecto_valido(parts[1]) {
                            let video_id = parts[1].to_string();
                            let content_hash = entry.content_hash();
                            let pid = project_id.clone();
                            let ah = app_handle.clone();
                            let bs = blobs_store.clone();
                            tokio::spawn(async move {
                                let blobs: &iroh_blobs::api::Store = &bs;
                                let Some(content) =
                                    read_blob_with_retries(blobs, content_hash, 5).await
                                else {
                                    log::warn!("No se pudo leer tracks del video {}", video_id);
                                    return;
                                };
                                let tracks: Vec<TrackEntry> = match serde_json::from_slice(&content)
                                {
                                    Ok(t) => t,
                                    Err(e) => {
                                        log::warn!(
                                            "Tracks remotos ilegibles para {}: {}",
                                            video_id,
                                            e
                                        );
                                        return;
                                    }
                                };
                                let app_state = ah.state::<crate::store::state::AppState>();
                                let vid = video_id.clone();
                                let _ = app_state.with_project_mut(&pid, |pf| {
                                    if let Some(v) = pf.videos.iter_mut().find(|v| v.id == vid) {
                                        v.tracks = tracks;
                                    }
                                });
                                let _ = ah.emit("db:tracks-changed", &video_id);
                                log::info!("Tracks remotos aplicados al video {}", video_id);
                            });
                        }
                    } else if key.starts_with("timeseries/") {
                        // Serie temporal nueva o modificada por un peer remoto.
                        let parts: Vec<&str> = key.split('/').collect();
                        // El id viene de la clave que escribió el par: sin separadores
                        // ni `..` antes de usarlo en una ruta.
                        if parts.len() == 3 && crate::store::state::id_de_proyecto_valido(parts[1]) {
                            let ts_id = parts[1].to_string();
                            let field = parts[2].to_string();
                            let content_hash = entry.content_hash();
                            let pid = project_id.clone();
                            let ah = app_handle.clone();
                            let bs = blobs_store.clone();
                            tokio::spawn(async move {
                                let blobs: &iroh_blobs::api::Store = &bs;
                                let Some(content) =
                                    read_blob_with_retries(blobs, content_hash, 5).await
                                else {
                                    log::warn!("No se pudo leer {} de la serie {}", field, ts_id);
                                    return;
                                };
                                let app_state = ah.state::<crate::store::state::AppState>();
                                let tsid = ts_id.clone();
                                let mut pending_data: Option<serde_json::Value> = None;
                                let applied = app_state
                                    .with_project_mut_ret(&pid, |pf| {
                                        // Crear la serie si aún no existe localmente
                                        if !pf.timeseries.iter().any(|t| t.id == tsid) {
                                            if field != "meta" {
                                                return false;
                                            }
                                            let Ok(meta) =
                                                serde_json::from_slice::<serde_json::Value>(
                                                    &content,
                                                )
                                            else {
                                                return false;
                                            };
                                            pf.timeseries.push(TimeSeriesEntry {
                                                id: tsid.clone(),
                                                subject_id: meta["subjectId"]
                                                    .as_str()
                                                    .map(|s| s.to_string()),
                                                name: meta["name"]
                                                    .as_str()
                                                    .unwrap_or("")
                                                    .to_string(),
                                                data: None,
                                                point_count: 0,
                                                series_count: 1,
                                                columns: None,
                                                annotations: vec![],
                                                uploaded: now_ms(),
                                                annotated: None,
                                                status: meta["status"]
                                                    .as_str()
                                                    .unwrap_or("pending")
                                                    .to_string(),
                                            });
                                            return true;
                                        }

                                        let Some(ts) =
                                            pf.timeseries.iter_mut().find(|t| t.id == tsid)
                                        else {
                                            return false;
                                        };

                                        match field.as_str() {
                                            "meta" => {
                                                if let Ok(meta) =
                                                    serde_json::from_slice::<serde_json::Value>(
                                                        &content,
                                                    )
                                                {
                                                    if let Some(name) = meta["name"].as_str() {
                                                        ts.name = name.to_string();
                                                    }
                                                    if let Some(status) = meta["status"].as_str() {
                                                        ts.status = status.to_string();
                                                    }
                                                    return true;
                                                }
                                                false
                                            }
                                            "data" => {
                                                // Los datos no entran en project.json:
                                                // se escriben aparte y aquí solo queda
                                                // el resumen para poder listarlos.
                                                if let Ok(data) =
                                                    serde_json::from_slice::<serde_json::Value>(
                                                        &content,
                                                    )
                                                {
                                                    let (points, count, cols) =
                                                        crate::store::timeseries::describe_data(
                                                            &data,
                                                        );
                                                    ts.point_count = points;
                                                    ts.series_count = count;
                                                    ts.columns = cols;
                                                    pending_data = Some(data);
                                                    return true;
                                                }
                                                false
                                            }
                                            "annots" => {
                                                if let Ok(annots) = serde_json::from_slice::<
                                                    Vec<TsAnnotationEntry>,
                                                >(
                                                    &content
                                                ) {
                                                    ts.annotated = if annots.is_empty() {
                                                        None
                                                    } else {
                                                        Some(now_ms())
                                                    };
                                                    ts.status = if annots.is_empty() {
                                                        "pending".to_string()
                                                    } else {
                                                        "annotated".to_string()
                                                    };
                                                    ts.annotations = annots;
                                                    return true;
                                                }
                                                false
                                            }
                                            _ => false,
                                        }
                                    })
                                    .unwrap_or(false);

                                if let Some(data) = pending_data {
                                    if let Err(e) =
                                        app_state.write_timeseries_data(&pid, &ts_id, &data)
                                    {
                                        log::warn!(
                                            "Error escribiendo datos remotos de la serie {}: {}",
                                            ts_id,
                                            e
                                        );
                                    }
                                }

                                if applied {
                                    let _ = ah.emit(
                                        "db:timeseries-changed",
                                        serde_json::json!({
                                            "projectId": &pid,
                                            "action": "updated",
                                            "timeseriesIds": [&ts_id],
                                        }),
                                    );
                                }
                            });
                        }
                    } else if key.starts_with("images/") && key.ends_with("/annots") {
                        let parts: Vec<&str> = key.split('/').collect();
                        // El id viene de la clave que escribió el par: sin separadores
                        // ni `..` antes de usarlo en una ruta.
                        if parts.len() == 3 && crate::store::state::id_de_proyecto_valido(parts[1]) {
                            let image_id = parts[1].to_string();
                            let content_hash = entry.content_hash();
                            let from_str = from.to_string();
                            // Quién escribió esta capa. Con lectura múltiple no se
                            // puede aplicar sin saberlo: lo de otro evaluador es
                            // su capa, no una corrección de la mía.
                            let autor = entry.author().to_string();
                            let pid = project_id.clone();
                            let ah = app_handle.clone();
                            let bs = blobs_store.clone();
                            tokio::spawn(async move {
                                let blobs: &iroh_blobs::api::Store = &bs;
                                let mut content_opt = None;
                                for attempt in 0..5u32 {
                                    if attempt > 0 {
                                        tokio::time::sleep(std::time::Duration::from_millis(200))
                                            .await;
                                    }
                                    match blobs.blobs().get_bytes(content_hash).await {
                                        Ok(c) => {
                                            content_opt = Some(c);
                                            break;
                                        }
                                        Err(e) if attempt == 4 => {
                                            log::warn!("Error leyendo blob de anotaciones para imagen {} después de 5 intentos: {}", image_id, e);
                                            return;
                                        }
                                        Err(_) => continue,
                                    }
                                }
                                let content = match content_opt {
                                    Some(c) => c,
                                    None => return,
                                };
                                if let Ok(annots) =
                                    serde_json::from_slice::<Vec<AnnotationEntry>>(&content)
                                {
                                    let app_state = ah.state::<crate::store::state::AppState>();
                                    let iid = image_id.clone();

                                    // Reglas y autor propio: deciden si lo que llega
                                    // es una capa ajena o la continuación de lo mío.
                                    let (reglas, yo) = {
                                        let p2p = ah.state::<crate::p2p::node::P2pState>();
                                        let sesiones = p2p.sessions.read().await;
                                        match sesiones.get(&pid) {
                                            Some(se) => {
                                                (se.rules.clone(), se.author_id.to_string())
                                            }
                                            None => (Default::default(), String::new()),
                                        }
                                    };
                                    let capa_ajena = reglas.lectura_multiple() && autor != yo;

                                    // Cegado: la capa de otro no se escribe siquiera en
                                    // el `project.json` local. Si se escribiera, la
                                    // vería quien no debe verla y el acuerdo que se
                                    // midiera después no diría nada.
                                    if capa_ajena && reglas.blind {
                                        return;
                                    }
                                    // Aplicar reintentando: la imagen puede estar agregándose en
                                    // paralelo por el handler de `meta` (imagen nueva). Sin esto las
                                    // marcas de una imagen recién subida se descartaban (find = None)
                                    // y nunca llegaban al peer.
                                    let mut applied = false;
                                    for attempt in 0..12u32 {
                                        if attempt > 0 {
                                            tokio::time::sleep(std::time::Duration::from_millis(
                                                300,
                                            ))
                                            .await;
                                        }
                                        let found = app_state
                                            .with_project_mut_ret(&pid, |pf| {
                                                if let Some(img) =
                                                    pf.images.iter_mut().find(|i| i.id == iid)
                                                {
                                                    if capa_ajena {
                                                        // Su lectura va a su capa y no
                                                        // toca la consolidada: pisarla
                                                        // sería volver a perder el
                                                        // desacuerdo que justifica leer
                                                        // dos veces.
                                                        let ahora = std::time::SystemTime::now()
                                                            .duration_since(std::time::UNIX_EPOCH)
                                                            .unwrap()
                                                            .as_millis()
                                                            as f64;
                                                        img.upsert_reading(
                                                            &autor,
                                                            Some(&from_str),
                                                            annots.clone(),
                                                            ahora,
                                                        );
                                                        return true;
                                                    }
                                                    // Fusionar, no reemplazar: lo que
                                                    // llega de un par puede no traer la
                                                    // procedencia que hay aquí, y
                                                    // escribirla encima la borraba. La
                                                    // regla es la misma del guardado
                                                    // local, incluida la constancia de
                                                    // lo que el par borró.
                                                    let ahora = std::time::SystemTime::now()
                                                        .duration_since(std::time::UNIX_EPOCH)
                                                        .unwrap()
                                                        .as_millis()
                                                        as f64;
                                                    let (fusionadas, rechazos) =
                                                        crate::store::images::aplicar_guardado(
                                                            &img.annotations,
                                                            &img.rejected,
                                                            &annots,
                                                            ahora,
                                                        );
                                                    img.annotations = fusionadas;
                                                    img.rejected = rechazos;
                                                    true
                                                } else {
                                                    false
                                                }
                                            })
                                            .unwrap_or(false);
                                        if found {
                                            applied = true;
                                            break;
                                        }
                                    }
                                    if !applied {
                                        log::warn!("Marcas para imagen {} descartadas: imagen no presente tras reintentos", iid);
                                        return;
                                    }
                                    let _ = ah.emit(
                                        "p2p:annotations-synced",
                                        serde_json::json!({
                                            "projectId": pid,
                                            "imageId": image_id,
                                            "annotations": annots,
                                            "from": from_str,
                                        }),
                                    );
                                    // Disparar refresco reactivo de la galería y de la imagen
                                    // abierta (useCurrentImage/useImages escuchan db:images-changed).
                                    // Sin esto las marcas remotas solo aparecían al reabrir el proyecto.
                                    let _ = ah.emit(
                                        "db:images-changed",
                                        serde_json::json!({
                                            "projectId": pid,
                                            "action": "updated",
                                            "imageIds": [&image_id],
                                        }),
                                    );
                                }
                            });
                        }
                    } else if key.starts_with("images/") && key.ends_with("/lock") {
                        let parts: Vec<&str> = key.split('/').collect();
                        // El id viene de la clave que escribió el par: sin separadores
                        // ni `..` antes de usarlo en una ruta.
                        if parts.len() == 3 && crate::store::state::id_de_proyecto_valido(parts[1]) {
                            let _image_id = parts[1];
                            if let Ok(content) = read_entry_bytes(&entry, blobs).await {
                                if let Ok(lock_info) =
                                    serde_json::from_slice::<ImageLockInfo>(&content)
                                {
                                    let _ = app_handle.emit(
                                        "p2p:image-locked",
                                        serde_json::json!({
                                            "projectId": project_id,
                                            "imageId": lock_info.image_id,
                                            "lockedBy": lock_info.locked_by,
                                            "lockedByName": lock_info.locked_by_name,
                                            "lockedAt": lock_info.locked_at,
                                            "expiresAt": lock_info.expires_at,
                                        }),
                                    );
                                } else {
                                    let _ = app_handle.emit(
                                        "p2p:image-unlocked",
                                        serde_json::json!({
                                            "projectId": project_id,
                                            "imageId": _image_id,
                                        }),
                                    );
                                }
                            }
                        }
                    } else if key.starts_with("meta/peers/") {
                        if let Ok(content) = read_entry_bytes(&entry, blobs).await {
                            if let Ok(peer_info) =
                                serde_json::from_slice::<serde_json::Value>(&content)
                            {
                                let node_id = key.strip_prefix("meta/peers/").unwrap_or("");
                                // Detectar si el peer salió
                                if peer_info.get("left").and_then(|v| v.as_bool()) == Some(true) {
                                    let _ = app_handle.emit(
                                        "p2p:peer-left",
                                        serde_json::json!({
                                            "projectId": project_id,
                                            "nodeId": node_id,
                                        }),
                                    );
                                } else {
                                    let _ = app_handle.emit(
                                        "p2p:peer-joined",
                                        serde_json::json!({
                                            "projectId": project_id,
                                            "nodeId": node_id,
                                            "displayName": peer_info["display_name"],
                                            "role": peer_info["role"],
                                            "lastSeen": peer_info["last_seen"],
                                        }),
                                    );
                                }
                            }
                        }
                    } else if key == "meta/session_closed" {
                        // La misma clave anuncia el cierre y, con motivo
                        // `resumed`, la reapertura.
                        let reanudada = match read_entry_bytes(&entry, blobs).await {
                            Ok(content) => serde_json::from_slice::<serde_json::Value>(&content)
                                .ok()
                                .and_then(|v| v["reason"].as_str().map(|r| r == "resumed"))
                                .unwrap_or(false),
                            Err(_) => false,
                        };
                        log::info!(
                            "Sesión {} por el host",
                            if reanudada { "reanudada" } else { "cerrada" }
                        );
                        let _ = app_handle.emit(
                            "p2p:host-stopped",
                            serde_json::json!({
                                "projectId": project_id,
                                "reason": if reanudada { "resumed" } else { "host_stopped" },
                            }),
                        );
                    } else if key == "meta/rules" {
                        if let Ok(content) = read_entry_bytes(&entry, blobs).await {
                            if let Ok(rules) = serde_json::from_slice::<SessionRules>(&content) {
                                let _ = app_handle.emit(
                                    "p2p:rules-updated",
                                    serde_json::json!({
                                        "projectId": project_id,
                                        "rules": rules,
                                    }),
                                );
                            }
                        }
                    } else if key.starts_with("batches/") {
                        if let Ok(content) = read_entry_bytes(&entry, blobs).await {
                            if let Ok(batch) = serde_json::from_slice::<super::BatchInfo>(&content)
                            {
                                let _ = app_handle.emit(
                                    "p2p:batch-assigned",
                                    serde_json::json!({
                                        "projectId": project_id,
                                        "batch": batch,
                                    }),
                                );
                            }
                        }
                    } else if key == "work/distribution" {
                        if let Ok(content) = read_entry_bytes(&entry, blobs).await {
                            if let Ok(dist) =
                                serde_json::from_slice::<super::WorkDistribution>(&content)
                            {
                                let _ = app_handle.emit(
                                    "p2p:distribution-updated",
                                    serde_json::json!({
                                        "projectId": project_id,
                                        "distribution": dist,
                                    }),
                                );
                            }
                        }
                    } else if key.starts_with("approval/") {
                        if let Ok(content) = read_entry_bytes(&entry, blobs).await {
                            if let Ok(approval) =
                                serde_json::from_slice::<super::PendingApproval>(&content)
                            {
                                match approval.status {
                                    super::ApprovalStatus::Pending => {
                                        let _ = app_handle.emit(
                                            "p2p:data-submitted",
                                            serde_json::json!({
                                                "projectId": project_id,
                                                "approval": approval,
                                            }),
                                        );
                                    }
                                    super::ApprovalStatus::Approved => {
                                        let _ = app_handle.emit(
                                            "p2p:data-approved",
                                            serde_json::json!({
                                                "projectId": project_id,
                                                "itemId": approval.item_id,
                                            }),
                                        );
                                    }
                                    super::ApprovalStatus::Rejected => {
                                        let _ = app_handle.emit(
                                            "p2p:data-rejected",
                                            serde_json::json!({
                                                "projectId": project_id,
                                                "itemId": approval.item_id,
                                            }),
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
                Ok(iroh_docs::engine::LiveEvent::SyncFinished(sync_event)) => {
                    let _ = app_handle.emit(
                        "p2p:session-status",
                        serde_json::json!({
                            "projectId": project_id,
                            "status": "connected",
                            "peer": sync_event.peer.to_string(),
                        }),
                    );
                }
                _ => {}
            }
        }
        // Stream cerrado: el doc fue cerrado o la conexión se perdió
        log::info!("Doc watcher finalizado — emitiendo desconexión");
        let _ = app_handle.emit(
            "p2p:session-status",
            serde_json::json!({
                "projectId": project_id,
                "status": "disconnected",
            }),
        );
    });
}

/// Inicia un heartbeat periódico que escribe `last_seen` en el doc para indicar presencia
pub fn start_heartbeat(
    namespace_id: iroh_docs::NamespaceId,
    author_id: iroh_docs::AuthorId,
    my_node_id: String,
    display_name: String,
    role: String,
    docs: iroh_docs::protocol::Docs,
) {
    tokio::spawn(async move {
        let joined_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as f64;

        loop {
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;

            let doc = match docs.open(namespace_id).await {
                Ok(Some(doc)) => doc,
                _ => {
                    log::info!("Heartbeat: doc cerrado, finalizando");
                    break;
                }
            };

            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as f64;

            let peer_info = serde_json::json!({
                "display_name": display_name,
                "role": role,
                "joined_at": joined_at,
                "last_seen": now,
            });

            let peer_key = format!("meta/peers/{}", my_node_id);
            if doc
                .set_bytes(
                    author_id,
                    peer_key.into_bytes(),
                    serde_json::to_vec(&peer_info).unwrap(),
                )
                .await
                .is_err()
            {
                log::info!("Heartbeat: error escribiendo, finalizando");
                break;
            }
        }
        log::info!("Heartbeat finalizado para {}", my_node_id);
    });
}
