use serde::Serialize;
use tauri::{Emitter, State};

use crate::store::AppState;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub update_available: bool,
    pub current_version: String,
    pub latest_version: String,
    pub release_url: String,
    pub release_notes: String,
}

#[tauri::command]
pub async fn check_for_updates() -> Result<UpdateInfo, String> {
    let current = env!("CARGO_PKG_VERSION");

    let client =
        crate::net::client_with_user_agent(crate::net::Purpose::UpdateCheck, "Annotix")?;

    let resp = client
        .get("https://api.github.com/repos/Debaq/Annotix/releases/latest")
        .send()
        .await
        .map_err(|e| format!("Error de red: {}", e))?;

    if !resp.status().is_success() {
        return Err(format!("GitHub API respondió con estado {}", resp.status()));
    }

    let body: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| format!("Error parseando respuesta: {}", e))?;

    let tag = body["tag_name"]
        .as_str()
        .ok_or("No se encontró tag_name en la release")?;
    let latest = tag.trim_start_matches('v');

    let release_url = body["html_url"]
        .as_str()
        .unwrap_or("https://github.com/Debaq/Annotix/releases")
        .to_string();

    let release_notes = body["body"].as_str().unwrap_or("").to_string();

    let update_available = version_is_newer(current, latest);

    Ok(UpdateInfo {
        update_available,
        current_version: current.to_string(),
        latest_version: latest.to_string(),
        release_url,
        release_notes,
    })
}

/// Compara dos versiones semánticas, retorna true si `latest` > `current`
fn version_is_newer(current: &str, latest: &str) -> bool {
    let parse = |v: &str| -> Vec<u64> { v.split('.').filter_map(|p| p.parse().ok()).collect() };
    let c = parse(current);
    let l = parse(latest);
    for i in 0..3 {
        let cv = c.get(i).copied().unwrap_or(0);
        let lv = l.get(i).copied().unwrap_or(0);
        if lv > cv {
            return true;
        }
        if lv < cv {
            return false;
        }
    }
    false
}

#[tauri::command]
pub fn is_setup_complete(state: State<AppState>) -> Result<bool, String> {
    let config = state.config.lock().map_err(|e| e.to_string())?;
    Ok(config.projects_dir.is_some())
}

#[tauri::command]
pub fn get_config(state: State<AppState>) -> Result<crate::store::config::AppConfig, String> {
    let config = state.config.lock().map_err(|e| e.to_string())?;
    Ok(config.clone())
}

#[tauri::command]
pub fn set_projects_dir(state: State<AppState>, path: String) -> Result<(), String> {
    let dir = std::path::PathBuf::from(&path);

    // Verificar que el directorio existe o crearlo
    if !dir.exists() {
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("No se pudo crear el directorio: {}", e))?;
    }

    let mut config = state.config.lock().map_err(|e| e.to_string())?;
    config.projects_dir = Some(dir);
    config.save(&state.data_dir)?;
    drop(config);
    // Los caches apuntan a rutas de la carpeta anterior.
    state.clear_caches();

    log::info!("Directorio de proyectos configurado: {}", path);
    Ok(())
}

/// Escanea una carpeta candidata a carpeta de trabajo buscando proyectos
/// recuperables (instalación nueva sobre datos viejos, carpetas copiadas,
/// escrituras interrumpidas). No modifica nada.
#[tauri::command]
pub fn scan_workspace(path: String) -> Result<crate::store::recovery::ScanReport, String> {
    crate::store::recovery::scan_workspace(std::path::Path::new(&path))
}

/// Repara las carpetas indicadas para que vuelvan a listarse como proyectos.
#[tauri::command]
pub fn restore_workspace(
    app: tauri::AppHandle,
    state: State<AppState>,
    path: String,
    projects: Vec<String>,
) -> Result<crate::store::recovery::RestoreReport, String> {
    let report = state.restore_workspace(std::path::Path::new(&path), &projects)?;
    if report.restored > 0 {
        let _ = app.emit("db:projects-changed", ());
    }
    Ok(report)
}

#[tauri::command]
pub fn save_network_config(
    state: State<AppState>,
    serve_auto_start: bool,
    serve_port: u16,
    serve_auto_save: bool,
    p2p_disabled: bool,
) -> Result<(), String> {
    let mut config = state.config.lock().map_err(|e| e.to_string())?;
    config.serve.auto_start = serve_auto_start;
    config.serve.port = serve_port;
    config.serve.auto_save = serve_auto_save;
    config.p2p_disabled = p2p_disabled;
    config.save(&state.data_dir)?;
    Ok(())
}

/// La clave de API de un LLM viaja a `base_url`: con `http://` iría en claro.
/// Se exige HTTPS salvo bucle local.
pub(crate) fn base_url_llm_valida(url: &str) -> Result<(), String> {
    let u = url.trim();
    if u.starts_with("https://") {
        return Ok(());
    }
    if let Some(resto) = u.strip_prefix("http://") {
        let host = resto.split(['/', ':', '?', '#']).next().unwrap_or("");
        if host == "localhost" || host == "127.0.0.1" || host == "[::1]" {
            return Ok(());
        }
    }
    Err("La URL base del LLM debe ser https:// (http:// solo para localhost o 127.0.0.1)".into())
}

#[cfg(test)]
mod seguridad_tests {
    use super::base_url_llm_valida;

    #[test]
    fn la_clave_de_llm_no_viaja_por_http_remoto() {
        assert!(base_url_llm_valida("https://api.openai.com/v1").is_ok());
        assert!(base_url_llm_valida("http://localhost:11434/v1").is_ok());
        assert!(base_url_llm_valida("http://127.0.0.1/v1").is_ok());
        assert!(base_url_llm_valida("http://evil.com/v1").is_err());
        assert!(base_url_llm_valida("http://localhost.evil.com/v1").is_err());
        assert!(base_url_llm_valida("ftp://x").is_err());
    }
}
