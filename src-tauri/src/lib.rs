mod agreement;
mod audit;
mod augment;
mod browser_automation;
mod commands;
mod contract;
mod crypto;
mod export;
mod hashchain;
mod import;
mod inference;
pub mod mcp;
mod medical;
mod net;
mod p2p;
mod serve;
mod store;
mod study;
mod tracking;
mod training;
mod utils;

#[cfg(test)]
mod tests;

use tauri::Manager;

/// Auto-instala el binario y libpdfium.so en `~/.local/bin/` la primera vez que
/// se ejecuta desde una carpeta arbitraria (Downloads, etc). Devuelve la ruta
/// del binario instalado para que `install_desktop_entry` apunte ahí en lugar
/// de a la carpeta temporal del usuario. Si ya estamos corriendo desde un dir
/// "estable" (system path o ~/.local/bin), no hace nada.
#[cfg(target_os = "linux")]
fn self_install_to_local_bin() -> Option<std::path::PathBuf> {
    use std::fs;
    if cfg!(debug_assertions) {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    let exe_parent = exe.parent()?.to_path_buf();
    let base = directories::BaseDirs::new()?;
    let install_dir = base.home_dir().join(".local/bin");

    // Si ya estamos en un path estable, no copiar.
    let stable_prefixes = [
        install_dir.clone(),
        std::path::PathBuf::from("/usr/bin"),
        std::path::PathBuf::from("/usr/local/bin"),
        std::path::PathBuf::from("/opt"),
    ];
    if stable_prefixes.iter().any(|p| exe_parent.starts_with(p)) {
        return None;
    }

    if fs::create_dir_all(&install_dir).is_err() {
        return None;
    }
    let target_bin = install_dir.join("annotix");

    // Copiar binario solo si difiere (tamaño + mtime) para soportar upgrades sin
    // sobrescribir innecesariamente.
    let src_meta = fs::metadata(&exe).ok();
    let dst_meta = fs::metadata(&target_bin).ok();
    let should_copy = match (src_meta.as_ref(), dst_meta.as_ref()) {
        (Some(s), Some(d)) => s.len() != d.len() || s.modified().ok() > d.modified().ok(),
        (Some(_), None) => true,
        _ => false,
    };
    if should_copy {
        if fs::copy(&exe, &target_bin).is_err() {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&target_bin, fs::Permissions::from_mode(0o755));
        }
    }

    // Copiar libpdfium.so si está al lado del binario fuente.
    let src_lib = exe_parent.join("libpdfium.so");
    if src_lib.exists() {
        let dst_lib = install_dir.join("libpdfium.so");
        let need = fs::metadata(&dst_lib)
            .ok()
            .map(|d| {
                fs::metadata(&src_lib)
                    .ok()
                    .map(|s| s.len() != d.len() || s.modified().ok() > d.modified().ok())
                    .unwrap_or(false)
            })
            .unwrap_or(true);
        if need {
            let _ = fs::copy(&src_lib, &dst_lib);
        }
    }

    Some(target_bin)
}

#[cfg(target_os = "linux")]
fn install_desktop_entry(installed_exec: Option<std::path::PathBuf>) {
    use std::fs;

    let Some(base) = directories::BaseDirs::new() else {
        return;
    };
    let data_home = base.data_local_dir();
    let apps_dir = data_home.join("applications");
    let icons_dir = data_home.join("icons/hicolor/512x512/apps");
    let desktop_path = apps_dir.join("annotix.desktop");
    let icon_path = icons_dir.join("annotix.png");

    let icon_bytes = include_bytes!("../icons/icon.png");
    if fs::create_dir_all(&icons_dir).is_ok() {
        let needs_write = fs::metadata(&icon_path)
            .map(|m| m.len() as usize != icon_bytes.len())
            .unwrap_or(true);
        if needs_write {
            let _ = fs::write(&icon_path, icon_bytes);
        }
    }

    let exec = installed_exec
        .and_then(|p| p.to_str().map(String::from))
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.to_str().map(String::from))
        })
        .unwrap_or_else(|| "annotix".to_string());

    let content = format!(
        "[Desktop Entry]\n\
         Name=Annotix\n\
         Comment=ML Dataset Annotation Tool\n\
         Exec=\"{exec}\" %U\n\
         Icon=annotix\n\
         Type=Application\n\
         Categories=Development;Graphics;Science;\n\
         StartupNotify=true\n\
         StartupWMClass=annotix\n"
    );

    if fs::create_dir_all(&apps_dir).is_ok() {
        let needs_write = fs::read_to_string(&desktop_path)
            .map(|s| s != content)
            .unwrap_or(true);
        if needs_write {
            let _ = fs::write(&desktop_path, &content);
            let _ = std::process::Command::new("update-desktop-database")
                .arg(&apps_dir)
                .status();
            let _ = std::process::Command::new("gtk-update-icon-cache")
                .arg("-f")
                .arg("-t")
                .arg(data_home.join("icons/hicolor"))
                .status();
        }
    }
}

use browser_automation::BrowserAutomationManager;
use inference::runner::InferenceProcessManager;
use inference::sam::state::SamState;
use store::AppState;
use training::cloud::CloudTrainingManager;
use training::runner::TrainingProcessManager;
use training::TrainingEnvCache;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    ffmpeg_the_third::init().expect("Error inicializando ffmpeg");

    #[cfg(target_os = "linux")]
    {
        let installed = self_install_to_local_bin();
        install_desktop_entry(installed);
    }

    let app_state = AppState::new().expect("Error inicializando AppState");

    tauri::Builder::default()
        .manage(app_state)
        .manage(TrainingProcessManager::new())
        .manage(CloudTrainingManager::new())
        .manage(TrainingEnvCache::new())
        .manage(InferenceProcessManager::new())
        .manage(SamState::new())
        .manage(BrowserAutomationManager::new())
        .manage(p2p::node::P2pState::new())
        .manage(serve::ServeState::new())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            // Logger activo en debug y release. En release escribe a archivo en
            // el directorio estándar de logs del SO (Linux: ~/.local/share/<app>/logs,
            // Windows: %APPDATA%\<app>\logs). Imprescindible para diagnosticar
            // crashes silenciosos en producción.
            app.handle().plugin(
                tauri_plugin_log::Builder::default()
                    .level(log::LevelFilter::Info)
                    .targets([
                        tauri_plugin_log::Target::new(tauri_plugin_log::TargetKind::Stdout),
                        tauri_plugin_log::Target::new(tauri_plugin_log::TargetKind::LogDir {
                            file_name: None,
                        }),
                    ])
                    .max_file_size(10_000_000)
                    .rotation_strategy(tauri_plugin_log::RotationStrategy::KeepAll)
                    .build(),
            )?;

            // Copias en claro para ffmpeg que un cierre abrupto dejó atrás.
            crate::store::io::limpiar_en_claro_huerfanos();

            if let Some(_window) = app.get_webview_window("main") {
                // Permitir acceso al micrófono en WebKitGTK (Linux)
                #[cfg(target_os = "linux")]
                {
                    _window
                        .with_webview(|wv| {
                            use webkit2gtk::{PermissionRequestExt, WebViewExt};
                            let wv = wv.inner();
                            wv.connect_permission_request(
                                |_wv, req: &webkit2gtk::PermissionRequest| {
                                    req.allow();
                                    true
                                },
                            );
                        })
                        .ok();
                }
            }

            // Migrar entrenamientos legacy a carpeta del proyecto.
            // Se ejecuta en thread separado para no bloquear el setup (UI).
            // Además se salta si ya corrió una vez (flag persistente en config.json).
            {
                let app_handle = app.handle().clone();
                std::thread::spawn(move || {
                    let state = app_handle.state::<store::AppState>();
                    let already_done = state
                        .get_app_config()
                        .map(|c| c.training_migration_v1_done)
                        .unwrap_or(false);
                    if already_done {
                        log::info!("Migración training v1 ya ejecutada, saltando");
                        return;
                    }
                    training::migrate::migrate_legacy_training_dirs(&state);
                    // Persistir flag
                    if let Ok(mut cfg) = state.get_app_config() {
                        cfg.training_migration_v1_done = true;
                        let _ = cfg.save(&state.data_dir);
                        if let Ok(mut guard) = state.config.lock() {
                            *guard = cfg;
                        }
                    }
                });
            }

            // Modo estudio: fijar el directorio de registros y cerrar los
            // archivos que quedaron abiertos por una muerte del proceso. La
            // sesión nueva la abre la interfaz (necesita el tamaño de pantalla).
            {
                let state = app.state::<store::AppState>();
                study::log::init(&state.data_dir);
                study::log::close_orphan_sessions();
            }

            // Reanudar extracciones de video interrumpidas
            commands::video_commands::resume_pending_extractions(app.handle().clone());

            // Reanudar sesión P2P si hay proyecto con p2p activa (respetando config)
            {
                let config = app
                    .state::<store::AppState>()
                    .get_app_config()
                    .unwrap_or_default();
                if !config.p2p_disabled {
                    // Precalentar el nodo y, aparte, reanudar sesión si la había.
                    warmup_p2p_node(app.handle().clone());
                    resume_p2p_session(app.handle().clone());
                } else {
                    log::info!("P2P deshabilitado en configuración, no se reanuda");
                }
            }

            // Auto-iniciar servidor de red si está configurado
            auto_start_serve(app.handle().clone());

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            // Proyectos
            commands::project_commands::create_project,
            commands::project_commands::get_project,
            commands::project_commands::list_projects,
            commands::project_commands::update_project,
            commands::project_commands::save_classes,
            commands::project_commands::get_class_usage,
            commands::project_commands::delete_project,
            commands::project_commands::set_project_folder,
            commands::medical_commands::import_medical_files,
            commands::medical_commands::rewindow_image,
            commands::medical_commands::get_window_presets,
            commands::contract_commands::get_training_readiness,
            commands::contract_commands::get_project_domain,
            commands::contract_commands::set_project_domain,
            commands::contract_commands::build_model_contract,
            commands::contract_commands::write_model_contract,
            commands::contract_commands::get_study_protocol,
            commands::contract_commands::set_study_protocol,
            commands::agreement_commands::get_corpus_agreement,
            commands::agreement_commands::get_discrepancy_queue,
            commands::agreement_commands::adjudicate_image,
            commands::audit_commands::verify_audit_log,
            commands::audit_commands::read_audit_tail,
            commands::project_commands::get_split_policy,
            commands::project_commands::set_split_policy,
            commands::crypto_commands::estado_cifrado,
            commands::crypto_commands::activar_cifrado,
            commands::crypto_commands::desactivar_cifrado,
            commands::crypto_commands::abrir_proyecto_cifrado,
            commands::crypto_commands::abrir_proyecto_recordado,
            commands::crypto_commands::cerrar_proyecto_cifrado,
            commands::crypto_commands::cambiar_frase_cifrado,
            commands::crypto_commands::anadir_frase_cifrado,
            commands::crypto_commands::quitar_frase_cifrado,
            commands::crypto_commands::exportar_clave_proyecto,
            commands::crypto_commands::importar_clave_proyecto,
            commands::augmentation_commands::get_augmentation_catalog,
            commands::augmentation_commands::get_augmentation_plan,
            commands::augmentation_commands::set_augmentation_plan,
            commands::augmentation_commands::preview_augmentation,
            commands::project_commands::reveal_project_folder,
            commands::project_commands::zip_project,
            commands::project_commands::update_project_image_format,
            commands::project_commands::update_project_webp_preset,
            // Imágenes
            commands::image_commands::upload_images,
            commands::image_commands::upload_image_bytes,
            commands::image_commands::get_image,
            commands::image_commands::list_images_by_project,
            commands::image_commands::get_image_data,
            commands::image_commands::get_thumbnail_data,
            commands::image_commands::get_image_file_path,
            commands::image_commands::save_annotations,
            commands::image_commands::submit_reading,
            commands::image_commands::get_readings_summary,
            commands::image_commands::set_image_background,
            commands::image_commands::delete_image,
            commands::image_commands::convert_project_images,
            // Series temporales
            commands::timeseries_commands::create_timeseries,
            commands::timeseries_commands::get_timeseries,
            commands::timeseries_commands::list_timeseries_by_project,
            commands::timeseries_commands::save_ts_annotations,
            commands::timeseries_commands::delete_timeseries,
            // Storage
            commands::storage_commands::get_storage_info,
            // Export
            commands::export_commands::export_dataset,
            // Import
            commands::import_commands::detect_import_format,
            commands::import_commands::import_dataset,
            commands::import_commands::analyze_tix_projects,
            commands::import_commands::merge_tix_projects,
            // CSV
            commands::csv_commands::parse_csv,
            commands::csv_commands::validate_csv,
            // Image processing
            commands::image_processing_commands::generate_thumbnail,
            commands::image_processing_commands::get_thumbnail_path,
            commands::image_processing_commands::generate_thumbnails_batch,
            // Video
            commands::video_commands::get_video_info,
            commands::video_commands::upload_video,
            commands::video_commands::extract_video_frames,
            commands::video_commands::cancel_video_extraction,
            commands::video_commands::get_video,
            commands::video_commands::list_videos_by_project,
            commands::video_commands::list_frames_by_video,
            commands::video_commands::delete_video,
            commands::video_commands::create_track,
            commands::video_commands::list_tracks_by_video,
            commands::video_commands::update_track,
            commands::video_commands::delete_track,
            commands::video_commands::set_keyframe,
            commands::video_commands::set_frame_reviewed,
            commands::video_commands::delete_keyframe,
            commands::video_commands::toggle_keyframe_enabled,
            commands::video_commands::bake_video_tracks,
            commands::video_commands::track_object_forward,
            // Config
            commands::config_commands::is_setup_complete,
            commands::config_commands::get_config,
            commands::config_commands::set_projects_dir,
            commands::config_commands::scan_workspace,
            commands::config_commands::restore_workspace,
            commands::config_commands::save_network_config,
            commands::config_commands::check_for_updates,
            // Modo estudio
            commands::study_commands::study_get_status,
            commands::study_commands::study_set_config,
            commands::study_commands::study_resume_session,
            commands::study_commands::study_log_emit,
            commands::study_commands::study_log_verify,
            commands::study_commands::study_log_list,
            commands::study_commands::study_log_export,
            commands::study_commands::study_open_logs_dir,
            commands::study_commands::study_get_taxonomy,
            // Training
            commands::training_commands::check_python_env,
            commands::training_commands::setup_python_env,
            commands::training_commands::detect_gpu,
            commands::training_commands::get_training_presets,
            commands::training_commands::get_yolo_models,
            commands::training_commands::start_training,
            commands::training_commands::cancel_training,
            commands::training_commands::resume_training,
            commands::training_commands::get_training_job,
            commands::training_commands::list_training_jobs,
            commands::training_commands::delete_training_job,
            commands::training_commands::export_trained_model,
            commands::training_commands::download_trained_model,
            commands::training_commands::get_available_backends,
            commands::subject_commands::get_subject_summary,
            commands::subject_commands::get_provenance_summary,
            commands::subject_commands::set_image_subjects,
            commands::subject_commands::set_video_subject,
            commands::subject_commands::preview_subject_pattern,
            commands::subject_commands::apply_subject_pattern,
            commands::subject_commands::apply_subject_map,
            commands::training_commands::get_all_backends,
            commands::training_commands::get_biomed_presets,
            commands::training_commands::preview_train_script,
            commands::training_commands::get_model_families,
            commands::training_commands::count_annotated_images,
            commands::training_commands::install_backend_packages,
            commands::training_commands::start_training_v2,
            commands::training_commands::generate_training_package,
            commands::training_commands::get_cloud_providers_config,
            commands::training_commands::save_cloud_provider_config,
            commands::training_commands::validate_cloud_credentials,
            commands::training_commands::download_cloud_model,
            // Tabular
            commands::tabular_commands::upload_tabular_file,
            commands::tabular_commands::create_tabular_data,
            commands::tabular_commands::update_tabular_rows,
            commands::tabular_commands::list_tabular_data,
            commands::tabular_commands::get_tabular_preview,
            commands::tabular_commands::update_tabular_config,
            commands::tabular_commands::delete_tabular_data,
            // Audio
            commands::audio_commands::upload_audio,
            commands::audio_commands::get_audio,
            commands::audio_commands::list_audio_by_project,
            commands::audio_commands::save_transcription,
            commands::audio_commands::delete_audio,
            commands::audio_commands::get_audio_file_path,
            commands::audio_commands::get_audio_data,
            commands::audio_commands::save_audio_annotation,
            // Audio Edit
            commands::audio_edit_commands::audio_trim,
            commands::audio_edit_commands::audio_cut,
            commands::audio_edit_commands::audio_delete_range,
            commands::audio_edit_commands::audio_split,
            commands::audio_edit_commands::audio_silence_range,
            commands::audio_edit_commands::audio_normalize,
            commands::audio_edit_commands::audio_equalize,
            // TTS Guided Recording
            commands::tts_commands::get_tts_sentences,
            commands::tts_commands::save_tts_sentences,
            commands::tts_commands::save_tts_recording,
            commands::tts_commands::link_tts_upload,
            commands::tts_commands::get_llm_config,
            commands::tts_commands::save_llm_config,
            commands::tts_commands::generate_tts_with_llm,
            commands::tts_commands::analyze_phonetic_coverage,
            // Settings
            commands::settings_commands::get_venv_info,
            commands::settings_commands::list_installed_packages,
            commands::settings_commands::update_packages,
            commands::settings_commands::install_pytorch,
            commands::settings_commands::install_onnx,
            commands::settings_commands::remove_venv,
            commands::settings_commands::detect_system_gpu,
            commands::settings_commands::get_log_dir_info,
            commands::settings_commands::open_log_dir,
            // P2P
            commands::p2p_commands::p2p_create_session,
            commands::p2p_commands::p2p_join_session,
            commands::p2p_commands::p2p_leave_session,
            commands::p2p_commands::p2p_pause_session,
            commands::p2p_commands::p2p_resume_session,
            commands::p2p_commands::p2p_get_session_info,
            commands::p2p_commands::p2p_get_all_sessions,
            commands::p2p_commands::p2p_lock_image,
            commands::p2p_commands::p2p_unlock_image,
            commands::p2p_commands::p2p_get_image_lock,
            commands::p2p_commands::p2p_get_image_locks,
            commands::p2p_commands::p2p_assign_batch,
            commands::p2p_commands::p2p_sync_annotations,
            commands::p2p_commands::p2p_list_peers,
            commands::p2p_commands::p2p_update_rules,
            commands::p2p_commands::p2p_get_rules,
            commands::p2p_commands::p2p_resume_download,
            commands::p2p_commands::p2p_distribute_work,
            commands::p2p_commands::p2p_adjust_assignment,
            commands::p2p_commands::p2p_get_distribution,
            commands::p2p_commands::p2p_get_work_stats,
            commands::p2p_commands::p2p_update_peer_role,
            commands::p2p_commands::p2p_submit_data,
            commands::p2p_commands::p2p_approve_data,
            commands::p2p_commands::p2p_reject_data,
            commands::p2p_commands::p2p_list_pending_approvals,
            // Browser Automation
            commands::automation_commands::detect_browsers,
            commands::automation_commands::start_browser_automation,
            commands::automation_commands::pause_automation,
            commands::automation_commands::resume_automation,
            commands::automation_commands::cancel_automation,
            commands::automation_commands::get_automation_session,
            commands::automation_commands::get_browser_automation_config,
            commands::automation_commands::save_browser_automation_config,
            commands::automation_commands::test_launch_browser,
            commands::automation_commands::list_provider_selectors,
            commands::automation_commands::get_provider_selectors,
            commands::automation_commands::save_provider_selectors,
            // Inference
            commands::inference_commands::upload_inference_model,
            commands::inference_commands::delete_inference_model,
            commands::inference_commands::list_inference_models,
            commands::inference_commands::update_model_config,
            commands::inference_commands::detect_model_metadata,
            commands::inference_commands::extract_model_archive,
            commands::inference_commands::parse_class_names,
            commands::inference_commands::parse_model_config,
            commands::inference_commands::start_batch_inference,
            commands::inference_commands::cancel_inference,
            commands::inference_commands::run_single_inference,
            commands::inference_commands::get_predictions,
            commands::inference_commands::clear_predictions,
            commands::inference_commands::accept_prediction,
            commands::inference_commands::reject_prediction,
            commands::inference_commands::convert_predictions,
            // Serve (red local)
            commands::serve_commands::start_serve,
            commands::serve_commands::stop_serve,
            commands::serve_commands::get_serve_status,
            commands::serve_commands::set_serve_auto_save,
            // Pixel processing (CLAHE, sharpness, flood-fill, audio peaks)
            commands::pixel_commands::process_image_filters,
            commands::pixel_commands::reclassify_mask_island,
            commands::pixel_commands::compute_audio_peaks,
            // PDF extraction
            commands::pdf_commands::extract_pdf_pages,
            // SAM (Segment Anything)
            commands::sam_commands::sam_load_model,
            commands::sam_commands::sam_encode_image,
            commands::sam_commands::sam_predict,
            commands::sam_commands::sam_auto_generate_masks,
            commands::sam_commands::sam_get_candidates,
            commands::sam_commands::sam_refilter_candidates,
            commands::sam_commands::sam_accept_mask,
            commands::sam_commands::sam_accept_refine,
            commands::sam_commands::sam_clear_refine,
            commands::sam_commands::sam_clear_cache,
            commands::sam_commands::sam_list_app_models,
            commands::sam_commands::sam_catalog,
            commands::sam_commands::sam_download_from_catalog,
            commands::sam_commands::sam_upload_app_model,
            commands::sam_commands::sam_delete_app_model,
        ])
        .build(tauri::generate_context!())
        .expect("error while running tauri application")
        .run(|_app, event| {
            // Cierre ordenado: `session.end` con motivo `app_close`.
            if let tauri::RunEvent::Exit = event {
                study::log::end_session("app_close");
            }
        });
}

/// Busca un proyecto con sesión P2P persistida y la reanuda en background
/// Precalienta el nodo iroh en background al arrancar, para que crear/unirse a
/// una sesión sea instantáneo en vez de quedarse "iniciando nodo p2p" (bind +
/// relay online tardan segundos). El nodo es lazy y compartido: `get_or_create_node`
/// es idempotente, así que si `resume_p2p_session` ya lo creó, esto lo reusa.
fn warmup_p2p_node(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let p2p = app.state::<p2p::node::P2pState>();
        match p2p.get_or_create_node().await {
            Ok(_) => log::info!("Nodo P2P precalentado"),
            Err(e) => log::warn!("No se pudo precalentar el nodo P2P: {}", e),
        }
    });
}

fn resume_p2p_session(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let app_state = app.state::<store::AppState>();
        let projects_dir = match app_state.projects_dir() {
            Ok(d) => d,
            Err(_) => return,
        };

        if !projects_dir.exists() {
            return;
        }

        let entries = match std::fs::read_dir(&projects_dir) {
            Ok(e) => e,
            Err(_) => return,
        };

        // Buscar el primer proyecto con p2p: Some(...)
        let mut found: Option<(String, store::project_file::P2pProjectConfig)> = None;
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() || !path.join("project.json").exists() {
                continue;
            }
            if let Ok(pf) = store::io::read_project(&path) {
                if let Some(p2p_config) = pf.p2p {
                    found = Some((pf.id, p2p_config));
                    break;
                }
            }
        }

        let (project_id, config) = match found {
            Some(f) => f,
            None => return,
        };

        log::info!("Reanudando sesión P2P para proyecto: {}", project_id);

        let p2p = app.state::<p2p::node::P2pState>();
        match p2p
            .resume_session(&app_state, &app, &project_id, config)
            .await
        {
            Ok(info) => {
                log::info!(
                    "Sesión P2P restaurada: {} (share_code: {})",
                    info.project_name,
                    info.share_code
                );
            }
            Err(e) => {
                log::warn!("No se pudo restaurar sesión P2P: {}", e);
                // Limpiar config p2p del proyecto si falló
                let _ = app_state.with_project_mut(&project_id, |pf| {
                    pf.p2p = None;
                });
            }
        }
    });
}

/// Auto-inicia el servidor de red si está configurado en config.json
fn auto_start_serve(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let app_state = app.state::<store::AppState>();
        let config = match app_state.get_app_config() {
            Ok(c) => c,
            Err(_) => return,
        };

        if !config.serve.auto_start {
            return;
        }

        let serve_state = app.state::<serve::ServeState>();
        let mut project_ids = config.serve.project_ids.clone();

        // Si no hay IDs específicos, compartir todos los proyectos
        if project_ids.is_empty() {
            if let Ok(summaries) = app_state.list_projects() {
                project_ids = summaries.into_iter().map(|s| s.id).collect();
            }
        }

        if project_ids.is_empty() {
            log::info!("Auto-serve: no hay proyectos para compartir");
            return;
        }

        let port = config.serve.port;
        let auto_save = config.serve.auto_save;

        match serve_state
            .start(app.clone(), project_ids, port, auto_save)
            .await
        {
            Ok(info) => {
                log::info!("Auto-serve: servidor iniciado en {:?}", info.urls);
            }
            Err(e) => {
                log::warn!("Auto-serve: no se pudo iniciar: {}", e);
            }
        }
    });
}
