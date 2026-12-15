use std::io::Write;
use std::path::Path;
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

use super::add_image_to_zip;
use crate::store::project_file::{ImageEntry, ProjectFile};
use crate::training::dataset::{generate_segmentation_mask, tiene_formas_de_mascara};

/// Máscaras semánticas: `images/` + `masks/` (PNG de 8 bits) + `classes.txt`.
///
/// El valor de cada píxel es el **índice** de la clase: 0 es el fondo e `i + 1`
/// la clase en la posición `i` del proyecto. Es lo que esperan
/// `segmentation_models_pytorch`, nnU-Net y MONAI, y es el mismo PNG que usa la
/// app para entrenar.
///
/// Antes el valor era `class_id * 255 / n`: la primera clase (id 0) valía 0 y se
/// confundía con el fondo, los valores no servían como índices y con ids no
/// contiguos saturaban en 255.
pub fn export<F: Fn(f64)>(
    project: &ProjectFile,
    images: &[ImageEntry],
    images_dir: &Path,
    file: std::fs::File,
    emit_progress: F,
) -> Result<(), String> {
    if !images.iter().any(tiene_formas_de_mascara) {
        return Err(
            "Ninguna anotación del proyecto se puede pintar en una máscara. \
             Elige otro formato de exportación."
                .to_string(),
        );
    }

    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let total = images.len() as f64;

    for (i, image_rec) in images.iter().enumerate() {
        // Sin nada que pintar y sin marca de fondo, la imagen no entra: una
        // máscara toda a cero diría "aquí no hay nada", y no es verdad.
        if tiene_formas_de_mascara(image_rec) || image_rec.is_background {
            add_image_to_zip(&mut zip, "images", image_rec, images_dir)?;

            // Siempre una máscara por imagen, también para los fondos: los
            // cargadores emparejan `images/` y `masks/` por nombre.
            let mask_png = generate_segmentation_mask(image_rec, project)?;
            let mask_name = replace_ext(&image_rec.name, "png");
            zip.start_file(format!("masks/{}", mask_name), options)
                .map_err(|e| e.to_string())?;
            zip.write_all(&mask_png).map_err(|e| e.to_string())?;
        }

        emit_progress(((i + 1) as f64 / total) * 100.0);
    }

    zip.start_file("classes.txt", options)
        .map_err(|e| e.to_string())?;
    zip.write_all(classes_txt(project).as_bytes())
        .map_err(|e| e.to_string())?;

    zip.finish().map_err(|e| e.to_string())?;
    Ok(())
}

/// `valor: nombre`, una línea por valor de píxel.
pub(crate) fn classes_txt(project: &ProjectFile) -> String {
    let mut out = "0: background\n".to_string();
    for (i, cls) in project.classes.iter().enumerate() {
        out.push_str(&format!(
            "{}: {}\n",
            i + 1,
            cls.name.replace(['\n', '\r'], " ")
        ));
    }
    out
}

fn replace_ext(filename: &str, new_ext: &str) -> String {
    match filename.rfind('.') {
        Some(pos) => format!("{}.{}", &filename[..pos], new_ext),
        None => format!("{}.{}", filename, new_ext),
    }
}
