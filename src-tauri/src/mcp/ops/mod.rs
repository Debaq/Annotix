//! Una función por herramienta, sobre [`AppState`]. Devuelven JSON y no escriben
//! en `audit.jsonl`: eso lo hace [`call`], que envuelve a todas por igual.

mod export;
mod import;
mod project;
mod session;

use serde_json::{json, Value};

use crate::store::project_file::ProjectFile;
use crate::store::state::AppState;

use super::meta::McpMeta;

pub const ACTOR: &str = "agent:mcp";

/// Herramientas que sólo leen: su resultado no se copia al registro.
const SOLO_LECTURA: &[&str] = &[
    "project_list",
    "project_status",
    "agreement_report",
    "conflicts_list",
    "audit_read",
    "audit_verify",
];

pub fn call(state: &AppState, tool: &str, args: &Value) -> Result<Value, String> {
    // El actor se declara ANTES de ejecutar: los eventos de dominio que escribe
    // `dispatch` (data.imported, classes.changed...) salían atribuidos a `local`
    // en la primera llamada de cada proyecto. Para `project_create` el id aún no
    // existe; ahí lo fija `registrar` y el evento de creación sale con el actor
    // correcto igualmente.
    if let Some(pid) = args
        .get("project")
        .and_then(|v| v.as_str())
        .and_then(|p| project::resolve(state, p).ok())
    {
        crate::audit::set_actor(&pid, Some(ACTOR.to_string()));
    }
    let res = dispatch(state, tool, args);
    registrar(state, tool, args, &res);
    res
}

fn dispatch(state: &AppState, tool: &str, a: &Value) -> Result<Value, String> {
    match tool {
        "project_create" => project::create(state, a),
        "project_list" => project::list(state),
        "project_status" => project::status(state, a),
        "project_delete" => project::delete(state, a),
        "import_images" => import::images(state, a),
        "images_delete" => import::delete_images(state, a),
        "import_annotations" => import::annotations(state, a),
        "session_create" => session::create(state, a),
        "session_close" => session::close(state, a),
        "agreement_report" => session::agreement(state, a),
        "conflicts_list" => session::conflicts(state, a),
        "export" => export::export(state, a),
        "audit_read" => export::audit_read(state, a),
        "audit_verify" => export::audit_verify(state, a),
        _ => Err(format!("Herramienta desconocida: {}", tool)),
    }
}

// ─── Registro ───────────────────────────────────────────────────────────────

fn registrar(state: &AppState, tool: &str, args: &Value, res: &Result<Value, String>) {
    let project_id = args
        .get("project")
        .and_then(|v| v.as_str())
        .and_then(|p| project::resolve(state, p).ok())
        .or_else(|| {
            res.as_ref()
                .ok()
                .and_then(|r| r.get("project_id"))
                .and_then(|v| v.as_str())
                .map(String::from)
        });
    let Some(pid) = project_id else { return };
    let Ok(dir) = state.project_dir(&pid) else { return };
    if !dir.exists() {
        return; // el proyecto se borró: lo anota `project::delete` aparte
    }
    crate::audit::set_actor(&pid, Some(ACTOR.to_string()));
    let (ok, result) = match res {
        Ok(v) if SOLO_LECTURA.contains(&tool) => (true, Value::Null),
        Ok(v) => (true, v.clone()),
        Err(e) => (false, json!(e)),
    };
    crate::audit::record_quiet(
        &dir,
        &pid,
        crate::audit::events::MCP_ACTION,
        json!({ "tool": tool, "args": args, "ok": ok, "result": result }),
    );
}

// ─── Utilidades de argumentos ───────────────────────────────────────────────

pub(crate) fn req_str<'a>(a: &'a Value, k: &str) -> Result<&'a str, String> {
    a.get(k)
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Falta el argumento '{}'", k))
}

pub(crate) fn opt_str<'a>(a: &'a Value, k: &str) -> Option<&'a str> {
    a.get(k).and_then(|v| v.as_str()).filter(|s| !s.is_empty())
}

/// Variable de entorno que el humano pone al registrar el servidor MCP para
/// permitir las herramientas destructivas. `confirm=true` lo escribe el propio
/// agente en la llamada, así que por sí solo no es una confirmación: un prompt
/// inyectado podría borrar un proyecto entero. Fuera de banda = configuración del
/// proceso, que el agente no controla.
pub const ENV_DESTRUCTIVAS: &str = "ANNOTIX_MCP_ALLOW_DESTRUCTIVE";

pub(crate) fn destructivas_permitidas() -> bool {
    matches!(std::env::var(ENV_DESTRUCTIVAS).as_deref(), Ok("1") | Ok("true"))
}

/// Un proyecto con sesión P2P donde esta máquina no es el anfitrión no admite
/// escrituras del agente: el MCP no pasa por los permisos de rol de la app.
pub(crate) fn exigir_no_colaborador(state: &AppState, id: &str, accion: &str) -> Result<(), String> {
    let rol = state.with_project(id, |pf| pf.p2p.as_ref().map(|p| p.role.clone()))?;
    match rol.as_deref() {
        // El anfitrión se guarda como `lead_researcher` (o `host` en proyectos
        // antiguos).
        Some(r) if r != "host" && r != "lead_researcher" => Err(format!(
            "{accion} no está permitido por MCP en un proyecto P2P donde esta máquina no es el anfitrión"
        )),
        _ => Ok(()),
    }
}

pub(crate) fn exigir_confirm(a: &Value, accion: &str) -> Result<(), String> {
    exigir_confirm_con(a, accion, destructivas_permitidas())
}

pub(crate) fn exigir_confirm_con(a: &Value, accion: &str, permitidas: bool) -> Result<(), String> {
    if !permitidas {
        return Err(format!(
            "{accion} es destructivo y está desactivado: el humano debe arrancar el servidor MCP con {ENV_DESTRUCTIVAS}=1"
        ));
    }
    if a.get("confirm").and_then(|v| v.as_bool()) == Some(true) {
        Ok(())
    } else {
        Err(format!(
            "{} es destructivo: repite la llamada con confirm=true",
            accion
        ))
    }
}

/// Resuelve el proyecto de los argumentos y deja el estado fresco: otro proceso
/// (la app) puede haber escrito desde la última llamada, y el cache de este proceso
/// no debe pisarlo.
pub(crate) fn proyecto(state: &AppState, a: &Value) -> Result<String, String> {
    let id = project::resolve(state, req_str(a, "project")?)?;
    state.evict_from_cache(&id);
    Ok(id)
}

pub(crate) fn meta_de(state: &AppState, id: &str) -> Result<McpMeta, String> {
    McpMeta::load(&state.project_dir(id)?)
}

// ─── Cegado ─────────────────────────────────────────────────────────────────

/// ¿Está la sesión ciega y sin resolver?
///
/// Mientras lo esté, ninguna herramienta devuelve más que conteos. Una imagen está
/// resuelta cuando tiene una etiqueta adjudicada, o cuando todas las lecturas
/// pedidas están entregadas y coinciden del todo (no hay nada que adjudicar).
pub(crate) fn ciego_sin_resolver(pf: &ProjectFile, meta: &McpMeta) -> bool {
    let Some(sesion) = meta.session.as_ref().filter(|_| meta.blind) else {
        return false;
    };
    let cola = crate::store::agreement::cola_de_discrepancias(pf, 500);
    let cola_completa = cola.len() >= 500;
    let discrepantes: std::collections::HashSet<&str> =
        cola.iter().map(|d| d.image_id.as_str()).collect();
    let repl = meta.replication();
    pf.images.iter().any(|img| {
        if !sesion.assignments.contains_key(&img.id) {
            return false;
        }
        let adjudicada = img
            .annotations
            .iter()
            .any(|an| an.origin.as_deref() == Some("adjudicated"));
        if adjudicada {
            return false;
        }
        img.submitted_readings() < repl
            || cola_completa
            || discrepantes.contains(img.id.as_str())
    })
}

/// Valida la ruta `output` de `export`: no puede ser un archivo existente (se
/// sobrescribiría `~/.bashrc` o `config.json` con un zip), ha de ser relativa a
/// nada peligroso (sin `..`) y su carpeta tiene que existir ya.
pub(crate) fn ruta_salida_permitida(out: &str) -> Result<std::path::PathBuf, String> {
    let p = std::path::PathBuf::from(out);
    if p.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Err("output no puede contener '..'".into());
    }
    if p.exists() {
        return Err("output ya existe: no se sobrescribe".into());
    }
    match p.parent() {
        Some(d) if d.as_os_str().is_empty() || d.is_dir() => {}
        _ => return Err("La carpeta de output no existe".into()),
    }
    if p.extension().and_then(|e| e.to_str()).map(|e| e.to_lowercase()).as_deref() != Some("zip") {
        return Err("output debe terminar en .zip".into());
    }
    Ok(p)
}

#[cfg(test)]
mod seguridad_tests {
    use super::*;

    #[test]
    fn confirm_true_del_agente_no_basta_sin_permiso_del_humano() {
        let a = json!({"confirm": true});
        assert!(exigir_confirm_con(&a, "Borrar", false).is_err());
        assert!(exigir_confirm_con(&a, "Borrar", true).is_ok());
        assert!(exigir_confirm_con(&json!({}), "Borrar", true).is_err());
    }

    #[test]
    fn output_de_export_se_restringe() {
        let tmp = tempfile::tempdir().unwrap();
        let existente = tmp.path().join("x.zip");
        std::fs::write(&existente, b"a").unwrap();
        assert!(ruta_salida_permitida(existente.to_str().unwrap()).is_err());
        assert!(ruta_salida_permitida(&format!("{}/../y.zip", tmp.path().display())).is_err());
        assert!(ruta_salida_permitida(tmp.path().join("nuevo.txt").to_str().unwrap()).is_err());
        assert!(ruta_salida_permitida(tmp.path().join("no/existe/a.zip").to_str().unwrap()).is_err());
        assert!(ruta_salida_permitida(tmp.path().join("ok.zip").to_str().unwrap()).is_ok());
    }
}
