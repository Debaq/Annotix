use base64::Engine;
use serde_json::json;
use std::collections::BTreeMap;
use zip::ZipArchive;

use super::yolo::{get_image_dimensions, list_files_in_folder, read_zip_bytes, read_zip_text};
use super::{create_annotation, create_class, ImageImportData, ImportData};

/// Importa máscaras semánticas: `images/` + `masks/` (+ `classes.txt`).
///
/// Cada valor de píxel distinto de cero es una clase. La máscara se parte en un
/// PNG con alfa por clase, que es como la app guarda las máscaras.
///
/// Antes el PNG del dataset se guardaba tal cual como una única anotación de
/// clase "object". Un PNG en grises es opaco entero, y la app lee la máscara por
/// el canal alfa: cada imagen quedaba marcada completa como una sola clase y las
/// clases reales del dataset se perdían.
pub fn import_data(archive: &mut ZipArchive<std::fs::File>) -> Result<ImportData, String> {
    let image_files = list_files_in_folder(archive, "images");
    let mask_files = list_files_in_folder(archive, "masks");

    if image_files.is_empty() {
        return Err("No se encontraron imágenes en images/".to_string());
    }
    if mask_files.is_empty() {
        return Err("No se encontraron máscaras en masks/".to_string());
    }

    // `valor: nombre` por línea, como lo escribe el exportador.
    let nombres: BTreeMap<u8, String> = read_zip_text(archive, "classes.txt")
        .map(|c| parse_classes_txt(&c))
        .unwrap_or_default();

    // Build mask lookup by base name
    let mut mask_map: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for mask_path in &mask_files {
        let mask_name = mask_path.rsplit('/').next().unwrap_or("");
        let base = strip_ext(mask_name).to_lowercase();
        if !base.is_empty() {
            mask_map.entry(base).or_insert_with(|| mask_path.clone());
        }
    }

    // Primera pasada: partir cada máscara por valor. El id de clase definitivo
    // no se conoce hasta haber visto todos los valores del dataset.
    struct Pendiente {
        name: String,
        data: Vec<u8>,
        width: u32,
        height: u32,
        /// (valor de píxel, PNG con alfa)
        capas: Vec<(u8, String)>,
    }
    let mut pendientes = Vec::new();
    let mut valores: std::collections::BTreeSet<u8> = Default::default();
    let mut ilegibles = 0usize;
    let mut sin_mascara = 0usize;
    let mut reescaladas = 0usize;

    for image_path in &image_files {
        let image_name = image_path.rsplit('/').next().unwrap_or("");
        if image_name.is_empty() {
            continue;
        }

        let image_data = match read_zip_bytes(archive, image_path) {
            Ok(d) => d,
            Err(_) => {
                ilegibles += 1;
                continue;
            }
        };
        let (width, height) = match get_image_dimensions(&image_data) {
            Ok(d) => d,
            Err(_) => {
                ilegibles += 1;
                continue;
            }
        };

        let base_name = strip_ext(image_name).to_lowercase();
        let mut capas = Vec::new();
        match mask_map
            .get(&base_name)
            .and_then(|p| read_zip_bytes(archive, p).ok())
            .and_then(|d| image::load_from_memory(&d).ok())
        {
            Some(mask) => {
                let mut gris = mask.to_luma8();
                if gris.width() != width || gris.height() != height {
                    gris = image::imageops::resize(
                        &gris,
                        width,
                        height,
                        image::imageops::FilterType::Nearest,
                    );
                    reescaladas += 1;
                }
                capas = partir_por_valor(&gris);
                valores.extend(capas.iter().map(|(v, _)| *v));
            }
            None => sin_mascara += 1,
        }

        pendientes.push(Pendiente {
            name: image_name.to_string(),
            data: image_data,
            width,
            height,
            capas,
        });
    }

    // Clases: las de `classes.txt` (aunque no aparezcan en ninguna máscara) más
    // los valores vistos, en orden de valor.
    valores.extend(nombres.keys().copied().filter(|v| *v != 0));
    if valores.is_empty() {
        return Err("Las máscaras no contienen ningún píxel distinto del fondo".to_string());
    }
    // Una máscara binaria guardada como 0/255 es una sola clase.
    let indice: BTreeMap<u8, i64> = valores
        .iter()
        .enumerate()
        .map(|(i, v)| (*v, i as i64))
        .collect();
    let classes = valores
        .iter()
        .map(|v| {
            let nombre = nombres
                .get(v)
                .cloned()
                .unwrap_or_else(|| format!("class_{}", v));
            create_class(indice[v], &nombre, None)
        })
        .collect();

    let images = pendientes
        .into_iter()
        .map(|p| ImageImportData {
            name: p.name,
            data: p.data,
            width: p.width,
            height: p.height,
            annotations: p
                .capas
                .into_iter()
                .map(|(v, png)| create_annotation(indice[&v], "mask", json!({ "base64png": png })))
                .collect(),
        })
        .collect();

    let mut warnings = Vec::new();
    if ilegibles > 0 {
        warnings.push(format!("{} imágenes ilegibles omitidas", ilegibles));
    }
    if sin_mascara > 0 {
        warnings.push(format!("{} imágenes sin máscara legible", sin_mascara));
    }
    if reescaladas > 0 {
        warnings.push(format!(
            "{} máscaras tenían otro tamaño que su imagen y se reescalaron",
            reescaladas
        ));
    }

    Ok(ImportData {
        classes,
        images,
        warnings,
        project_type: Some("mask".to_string()),
    })
}

fn parse_classes_txt(content: &str) -> BTreeMap<u8, String> {
    content
        .lines()
        .filter_map(|l| {
            let (v, nombre) = l.split_once(':')?;
            Some((v.trim().parse::<u8>().ok()?, nombre.trim().to_string()))
        })
        .filter(|(_, n)| !n.is_empty())
        .collect()
}

/// Un PNG RGBA por cada valor de gris distinto de cero: opaco donde la máscara
/// tiene ese valor, transparente en el resto.
fn partir_por_valor(gris: &image::GrayImage) -> Vec<(u8, String)> {
    let mut presentes = [false; 256];
    for p in gris.pixels() {
        presentes[p[0] as usize] = true;
    }
    let engine = base64::engine::general_purpose::STANDARD;
    (1..=255u8)
        .filter(|v| presentes[*v as usize])
        .filter_map(|v| {
            let mut capa = image::RgbaImage::new(gris.width(), gris.height());
            for (src, dst) in gris.pixels().zip(capa.pixels_mut()) {
                if src[0] == v {
                    *dst = image::Rgba([255, 255, 255, 255]);
                }
            }
            let mut buf = std::io::Cursor::new(Vec::new());
            capa.write_to(&mut buf, image::ImageFormat::Png).ok()?;
            Some((
                v,
                format!("data:image/png;base64,{}", engine.encode(buf.into_inner())),
            ))
        })
        .collect()
}

fn strip_ext(filename: &str) -> &str {
    match filename.rfind('.') {
        Some(pos) => &filename[..pos],
        None => filename,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cada_valor_es_una_capa_con_alfa() {
        let mut gris = image::GrayImage::new(4, 2);
        gris.put_pixel(0, 0, image::Luma([1]));
        gris.put_pixel(1, 0, image::Luma([1]));
        gris.put_pixel(3, 1, image::Luma([2]));
        let capas = partir_por_valor(&gris);
        assert_eq!(capas.iter().map(|c| c.0).collect::<Vec<_>>(), [1, 2]);

        let bits =
            crate::training::dataset::decodificar_mascara(&capas[0].1, 4, 2).unwrap();
        assert_eq!(bits, [true, true, false, false, false, false, false, false]);
        let bits =
            crate::training::dataset::decodificar_mascara(&capas[1].1, 4, 2).unwrap();
        assert_eq!(bits.iter().filter(|b| **b).count(), 1);
        assert!(bits[7]);
    }

    #[test]
    fn classes_txt_del_exportador() {
        let m = parse_classes_txt("0: background\n1: tumor\n2: edema: leve\n");
        assert_eq!(m[&1], "tumor");
        assert_eq!(m[&2], "edema: leve");
    }
}
